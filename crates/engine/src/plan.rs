//! As decisões da escrita e da passada da nuvem, separadas de quem as executa.
//!
//! Cada função recebe os fatos já coletados (o item no disco, o que o índice conhece, o item da
//! nuvem, a linha do registro do estado sincronizado, as operações na fila) e devolve o que fazer.
//! Nada aqui fala com a rede nem mexe no disco. O hash do arquivo, a única coisa que exige ler o
//! disco, entra como uma função que a decisão chama só quando precisa: devolve `Ok(None)` quando
//! o conteúdo não está inteiro no disco.
//!
//! Os testes no fim seguem a matriz de casos de `docs/ANALISE.md` (seção 4): cada caso tem o
//! nome da linha da matriz.

use std::collections::{HashMap, HashSet};

use graph::DriveItem;
use mount::{Entry, LocalItem};

use crate::hash;
use crate::index::{AccountPhase, IndexedItem, SyncedFile, WriteOp, WriteOpKind, key};
use crate::mount_backend::{decode_blob, decode_blob_full, parse_rfc3339, same_item};
use crate::write_rules::{needs_confirmation, split_path};

/// Nova tentativa depois de falha de rede, em segundos (dobra a cada falha, até 1 h).
pub const RETRY_SECS: i64 = 30;
pub const RETRY_MAX_SECS: i64 = 3600;

/// `path` está dentro de `dir` (ou é ele), sem diferença de maiúsculas.
pub fn is_within(path: &str, dir: &str) -> bool {
    let (path, dir) = (key(path), key(dir));
    path == dir || path.starts_with(&format!("{dir}/"))
}

/// Espera antes da próxima tentativa de algo que já falhou `attempts` vezes.
pub fn retry_wait(attempts: u32) -> i64 {
    (RETRY_SECS << attempts.min(7)).min(RETRY_MAX_SECS)
}

/// Operação de uma conta que ainda não está pronta: olha de novo depois disto, em segundos, sem
/// contar como falha.
pub const ACCOUNT_WAIT_SECS: i64 = 30;

// ---- Fase das contas (A7) ----

/// Quais contas podem ter algo apagado, trocado ou enviado por causa do índice. Uma conta que não
/// está pronta (primeira listagem, ressincronização, pasta-base sumida) tem o índice incompleto:
/// faltar nele não quer dizer que o item sumiu da nuvem.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountGate {
    waiting: HashSet<String>,
}

impl AccountGate {
    /// `accounts`: as contas conectadas, com a fase de cada uma (sem fase = primeira listagem).
    pub fn new<'a>(
        accounts: impl IntoIterator<Item = &'a str>,
        phases: &HashMap<String, AccountPhase>,
    ) -> Self {
        Self {
            waiting: accounts
                .into_iter()
                .filter(|id| phases.get(*id) != Some(&AccountPhase::Ready))
                .map(str::to_owned)
                .collect(),
        }
    }

    /// A conta está pronta. Uma conta desconectada conta como pronta: o que é dela sai da pasta.
    pub fn ready(&self, account_id: &str) -> bool {
        !self.waiting.contains(account_id)
    }

    pub fn all_ready(&self) -> bool {
        self.waiting.is_empty()
    }

    /// A passada da nuvem pode tirar ou trocar este item do disco: arquivo de conta pronta, ou
    /// pasta com todas as contas prontas (uma pasta junta as pastas de mesmo caminho de todas as
    /// contas, e a que falta no índice pode estar numa conta que ainda não terminou).
    pub fn settled(&self, item: &LocalItem) -> bool {
        if item.is_folder {
            return self.all_ready();
        }
        item.placeholder
            .as_ref()
            .and_then(|state| decode_blob(&state.blob))
            .is_none_or(|(account_id, _)| self.ready(&account_id))
    }
}

/// Para onde vai um arquivo novo, olhando a fase das contas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewFileGate {
    /// Escolher entre estas contas (as prontas).
    Choose(Vec<usize>),
    /// A pasta do arquivo está mais completa numa conta que não está pronta (ou nenhuma está
    /// pronta): esperar, em vez de criar a pasta em outra conta e dividir a estrutura.
    Wait,
}

/// `depths`: para cada conta com pasta-base, se está pronta e até que profundidade o caminho do
/// arquivo já existe nela.
pub fn new_file_gate(depths: &[(bool, usize)]) -> NewFileGate {
    let best_ready = depths
        .iter()
        .filter(|(ready, _)| *ready)
        .map(|(_, depth)| *depth)
        .max();
    let Some(best_ready) = best_ready else {
        return NewFileGate::Wait;
    };
    if depths
        .iter()
        .any(|(ready, depth)| !ready && *depth > best_ready)
    {
        return NewFileGate::Wait;
    }
    NewFileGate::Choose(
        depths
            .iter()
            .enumerate()
            .filter(|(_, (ready, _))| *ready)
            .map(|(index, _)| index)
            .collect(),
    )
}

// ---- Estado sincronizado ----

/// Placeholder com a mesma data com que foi criado a partir da nuvem: o conteúdo não mudou no
/// computador, mesmo que o Windows tenha tirado a marca de sincronizado (renomear faz isso).
pub fn untouched(local: &LocalItem) -> bool {
    local
        .placeholder
        .as_ref()
        .and_then(|state| decode_blob_full(&state.blob))
        .and_then(|(_, _, base)| base)
        .is_some_and(|base| local.modified_unix == Some(base))
}

/// A linha do registro só vale para o placeholder do mesmo item e da mesma versão da nuvem (a
/// data no blob é a da linha; a passada da nuvem troca as duas).
pub fn valid_row(local: &LocalItem, row: Option<SyncedFile>) -> Option<SyncedFile> {
    let (account_id, item_id, base) = local
        .placeholder
        .as_ref()
        .and_then(|state| decode_blob_full(&state.blob))?;
    row.filter(|row| {
        row.account_id == account_id && row.item_id == item_id && row.cloud_mtime == base
    })
}

/// Data e tamanho do arquivo iguais aos da última sincronização. Com a linha do registro, compara
/// com ela; sem, com a data com que o placeholder veio da nuvem ([`untouched`]).
pub fn same_metadata(local: &LocalItem, row: Option<&SyncedFile>) -> bool {
    match row {
        Some(row) => row.size == local.size && row.local_mtime == local.modified_unix,
        None => untouched(local),
    }
}

/// A nuvem mudou o conteúdo desde a última sincronização? Com a linha do registro, pela versão do
/// conteúdo (`cTag`, que não muda ao renomear); a linha de um download não tem `cTag`, e aí vale o
/// hash. A data é o último recurso: renomear na nuvem muda a data sem mudar o conteúdo (31/12:
/// renomear e logo alterar gerava "(conflito PC)" falso). Sem a linha, pela data do placeholder.
pub fn cloud_changed(row: Option<&SyncedFile>, cloud: &DriveItem, base: Option<i64>) -> bool {
    let cloud_modified = cloud
        .last_modified_date_time
        .as_deref()
        .and_then(parse_rfc3339);
    match row {
        Some(row) => match (&row.ctag, &cloud.c_tag) {
            (Some(before), Some(now)) => before != now,
            _ => match (row.quick_xor.as_deref(), cloud_hash(cloud)) {
                (Some(before), Some(now)) => before != now,
                _ => cloud_modified != row.cloud_mtime,
            },
        },
        None => base.is_some() && cloud_modified != base,
    }
}

fn cloud_hash(item: &DriveItem) -> Option<&str> {
    item.hashes()
        .and_then(|hashes| hashes.quick_xor_hash.as_deref())
}

/// Placeholder que o Windows deu como alterado: o conteúdo ainda é o da última sincronização?
/// Data e tamanho iguais não bastam (C1: há programas que gravam e preservam os dois). Com o
/// arquivo inteiro no disco, compara o hash com `expected` (o da nuvem) ou o do registro. `row`
/// já passou por [`valid_row`]; `path` só vai para o log.
pub fn same_as_synced<E>(
    path: &str,
    local: &LocalItem,
    row: Option<&SyncedFile>,
    expected: Option<&str>,
    hash: impl FnOnce() -> Result<Option<String>, E>,
) -> Result<bool, E> {
    let Some(state) = local.placeholder.as_ref() else {
        return Ok(false);
    };
    if !same_metadata(local, row) {
        return Ok(false);
    }
    if state.on_disk < local.size {
        // Nem tudo está no disco: nenhum programa gravou (gravar baixa o arquivo inteiro).
        return Ok(true);
    }
    let Some(expected) = expected.or(row.and_then(|row| row.quick_xor.as_deref())) else {
        tracing::info!(
            caminho = path,
            "sem hash da nuvem para conferir; o arquivo sobe de novo"
        );
        return Ok(false);
    };
    match hash()? {
        Some(actual) if hash::same_hash(&actual, expected) => Ok(true),
        Some(_) => {
            tracing::info!(
                caminho = path,
                "conteúdo mudou com a mesma data e tamanho; o arquivo sobe"
            );
            Ok(false)
        }
        // Um trecho não estava no disco (o Windows disse que estava): não foi alterado.
        None => Ok(true),
    }
}

// ---- Arquivos novos e alterados ----

/// O primeiro passo para um caminho que mudou no disco.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileStep {
    /// Nada a enviar: ignorado, sumiu, pasta do Acervo ou placeholder sincronizado.
    Nothing,
    /// Pasta criada no computador: o que tiver dentro entra na fila (a pasta é criada na nuvem
    /// junto com o primeiro arquivo).
    QueueChildren,
    /// Arquivo comum: religar ao item da nuvem ou enviar como novo ([`plain_file`]).
    Plain,
    /// Placeholder alterado no computador ([`changed_file`]).
    Changed,
}

pub fn file_step(local: Option<&LocalItem>, ignored: bool) -> FileStep {
    let Some(local) = local.filter(|_| !ignored) else {
        return FileStep::Nothing;
    };
    if local.is_folder {
        return if local.placeholder.is_none() {
            FileStep::QueueChildren
        } else {
            FileStep::Nothing
        };
    }
    match &local.placeholder {
        None => FileStep::Plain,
        Some(state) if !state.in_sync => FileStep::Changed,
        Some(_) => FileStep::Nothing,
    }
}

/// O que fazer com um arquivo comum (sem ser placeholder).
#[derive(Debug, Clone, PartialEq)]
pub enum Plain {
    /// Igual ao item da nuvem no mesmo caminho: volta a ser placeholder sincronizado, sem enviar.
    Reclaim(IndexedItem),
    /// O mesmo item, sincronizado, que só mudou no computador (um programa salvou trocando o
    /// arquivo inteiro): volta a ser placeholder "alterado" e sobe como alteração do item, sem
    /// cópia "(conflito PC)".
    AdoptAsChange(IndexedItem),
    /// Arquivo novo (ou outra versão de um item que mudou na nuvem): sobe como novo.
    UploadNew,
}

/// `items`: o que o índice conhece nesse caminho. `row`: a linha do registro do caminho, de
/// qualquer item. `hash` lê o arquivo, que está inteiro no disco.
pub fn plain_file<E>(
    local: &LocalItem,
    items: &[IndexedItem],
    row: Option<&SyncedFile>,
    hash: impl FnOnce() -> Result<Option<String>, E>,
) -> Result<Plain, E> {
    let mut files = items.iter().filter(|item| !item.is_folder);
    let (Some(item), None) = (files.next(), files.next()) else {
        return Ok(Plain::UploadNew);
    };
    let modified = item.modified_at.as_deref().and_then(parse_rfc3339);
    let row = row.filter(|row| row.account_id == item.account_id && row.item_id == item.id);
    // Com hash conhecido, só o conteúdo decide. Data e tamanho iguais não bastam (C1, C3): um
    // programa que salva trocando o arquivo inteiro deixa um arquivo comum no lugar do
    // placeholder, e pode preservar os dois.
    let expected = item
        .quick_xor
        .as_deref()
        .or(row.and_then(|row| row.quick_xor.as_deref()));
    let same = item.size == local.size
        && match expected {
            Some(expected) => hash()?.is_some_and(|actual| hash::same_hash(&actual, expected)),
            // Sem hash: baixado e desfeito pela desinstalação (a data é a da nuvem), ou enviado
            // e o app parou antes de converter (A3, o registro guardou).
            None => {
                (modified.is_some() && modified == local.modified_unix)
                    || row.is_some_and(|row| {
                        row.size == local.size && row.local_mtime == local.modified_unix
                    })
            }
        };
    if same {
        return Ok(Plain::Reclaim(item.clone()));
    }
    let cloud_unchanged =
        row.is_some_and(
            |row| match (row.quick_xor.as_deref(), item.quick_xor.as_deref()) {
                (Some(before), Some(now)) => hash::same_hash(before, now),
                _ => modified.is_some() && modified == row.cloud_mtime,
            },
        );
    Ok(if cloud_unchanged {
        Plain::AdoptAsChange(item.clone())
    } else {
        Plain::UploadNew
    })
}

/// Placeholder alterado, antes de perguntar à nuvem: só parte do conteúdo no disco e outra data
/// ou tamanho não é alteração (um programa que grava baixa o arquivo inteiro antes).
pub fn changed_is_partial(local: &LocalItem, row: Option<&SyncedFile>) -> bool {
    local
        .placeholder
        .as_ref()
        .is_some_and(|state| state.on_disk < local.size)
        && !same_metadata(local, row)
}

/// O que fazer com um placeholder alterado no computador, sabendo como o item está na nuvem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Changed {
    /// Apagado na nuvem enquanto era alterado aqui: sobe como arquivo novo.
    UploadAsNew,
    /// O conteúdo é o da última sincronização (o Windows tira a marca ao renomear): só volta a
    /// ser sincronizado.
    MarkSynced,
    /// Mudou nos dois lados: a versão do computador sobe com outro nome.
    Conflict,
    /// Mudou só no computador: substitui o conteúdo do item.
    Replace,
}

/// `row` já passou por [`valid_row`]; `base` é a data da nuvem guardada no placeholder.
pub fn changed_file<E>(
    path: &str,
    local: &LocalItem,
    row: Option<&SyncedFile>,
    base: Option<i64>,
    cloud: Option<&DriveItem>,
    hash: impl FnOnce() -> Result<Option<String>, E>,
) -> Result<Changed, E> {
    let Some(cloud) = cloud else {
        return Ok(Changed::UploadAsNew);
    };
    let changed_in_cloud = cloud_changed(row, cloud, base);
    if !changed_in_cloud
        && cloud.size == local.size
        && same_as_synced(path, local, row, cloud_hash(cloud), hash)?
    {
        return Ok(Changed::MarkSynced);
    }
    Ok(if changed_in_cloud {
        Changed::Conflict
    } else {
        Changed::Replace
    })
}

// ---- Movimentos sem aviso do Windows ----

/// O item da nuvem do placeholder em `path` está em outro caminho no índice: foi movido ou
/// renomeado sem o Windows avisar (com o app fechado ou desconectado).
pub fn is_unseen_move(path: &str, known: &IndexedItem) -> bool {
    !known.is_folder && key(&known.path) != key(path)
}

/// O que fazer com um movimento sem aviso.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Move {
    /// Já anotado (pelo aviso do Windows ou numa passada anterior).
    AlreadyQueued,
    /// Outro item da nuvem já ocupa o caminho novo: não dá para mover para lá.
    TargetTaken,
    /// O lugar antigo tem outro arquivo: ignorado.
    OldPlaceTaken,
    /// Anotar o renomear na nuvem (de `known.path` para `path`). `remove_duplicate`: o Windows
    /// recriou o mesmo item no lugar antigo a partir do índice, e ele sai do disco. `drop`: as
    /// exclusões pendentes do mesmo item, que caem (apagar o duplicado apagaria o item movido).
    Adopt {
        remove_duplicate: bool,
        drop: Vec<i64>,
    },
}

/// `taken`: o índice tem algum item em `path`. `old`: o que está no disco no caminho antigo.
pub fn unseen_move(
    path: &str,
    account_id: &str,
    item_id: &str,
    known: &IndexedItem,
    ops: &[WriteOp],
    taken: bool,
    old: Option<&LocalItem>,
) -> Move {
    let same_item = |op: &WriteOp| {
        op.account_id.as_deref() == Some(account_id) && op.item_id.as_deref() == Some(item_id)
    };
    if ops.iter().any(|op| {
        op.kind == WriteOpKind::Rename
            && (same_item(op)
                || op
                    .target
                    .as_deref()
                    .is_some_and(|target| key(target) == key(path)))
    }) {
        return Move::AlreadyQueued;
    }
    if taken {
        return Move::TargetTaken;
    }
    let remove_duplicate = match old {
        None => false,
        Some(old) => {
            let duplicate = old.placeholder.as_ref().is_some_and(|state| {
                state.in_sync
                    && decode_blob(&state.blob).as_ref()
                        == Some(&(account_id.to_owned(), item_id.to_owned()))
            });
            if !duplicate {
                return Move::OldPlaceTaken;
            }
            true
        }
    };
    let drop = ops
        .iter()
        .filter(|op| {
            op.kind == WriteOpKind::Delete
                && (same_item(op)
                    || (op.item_id.is_none() && !op.is_folder && key(&op.path) == key(&known.path)))
        })
        .map(|op| op.id)
        .collect();
    Move::Adopt {
        remove_duplicate,
        drop,
    }
}

// ---- Renomear e apagar guardados ----

/// Exclusões que estão dentro de outra exclusão da mesma lista não contam de novo.
pub fn top_level_deletes(paths: &[String]) -> Vec<usize> {
    (0..paths.len())
        .filter(|&index| {
            !paths.iter().enumerate().any(|(other, dir)| {
                other != index
                    && is_within(&paths[index], dir)
                    && (key(dir) != key(&paths[index]) || other < index)
            })
        })
        .collect()
}

/// A próxima coisa a fazer na fila de renomear/apagar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NextOp {
    Idle,
    /// Exclusão em massa: estas exclusões esperam confirmação na tela Início.
    Hold {
        ids: Vec<i64>,
        files: u64,
        bytes: u64,
    },
    Run(i64),
}

/// `confirmed`: exclusões já confirmadas. `uploading`: caminhos subindo agora. `size_of`: quantos
/// arquivos e bytes uma exclusão tira da nuvem. `settle`: segundos que uma operação nova espera
/// antes de conferir o disco.
pub fn next_op(
    ops: &[WriteOp],
    confirmed: &[i64],
    uploading: &[String],
    now: i64,
    settle: i64,
    size_of: impl Fn(&WriteOp) -> (u64, u64),
) -> NextOp {
    let ready: Vec<&WriteOp> = ops
        .iter()
        .filter(|op| !op.held && op.next_try_at <= now && op.created_at + settle <= now)
        .collect();
    if ready.is_empty() {
        return NextOp::Idle;
    }
    // Trava de exclusão em massa: o que ainda não foi confirmado é somado junto.
    let deletes: Vec<&WriteOp> = ops
        .iter()
        .filter(|op| op.kind == WriteOpKind::Delete && !op.held && !confirmed.contains(&op.id))
        .collect();
    if !deletes.is_empty() {
        let paths: Vec<String> = deletes.iter().map(|op| op.path.clone()).collect();
        let (mut files, mut bytes) = (0, 0);
        for index in top_level_deletes(&paths) {
            let (f, b) = size_of(deletes[index]);
            files += f;
            bytes += b;
        }
        if needs_confirmation(files, bytes) {
            return NextOp::Hold {
                ids: deletes.iter().map(|op| op.id).collect(),
                files,
                bytes,
            };
        }
    }
    let renames_pending = ops.iter().any(|op| op.kind == WriteOpKind::Rename);
    ready
        .iter()
        // Apagar só depois de todo renomear pendente: um item movido para fora de uma pasta
        // apagada precisa sair dela na nuvem antes.
        .filter(|op| op.kind == WriteOpKind::Rename || !renames_pending)
        // Uma operação que envolve um arquivo subindo agora espera o envio terminar.
        .filter(|op| {
            !uploading.iter().any(|busy| {
                is_within(busy, &op.path)
                    || op
                        .target
                        .as_deref()
                        .is_some_and(|target| is_within(busy, target))
            })
        })
        // Renomear antes de apagar; exclusões da pasta mais de fora para a mais de dentro.
        .min_by_key(|op| {
            (
                op.kind == WriteOpKind::Delete,
                op.path.matches('/').count(),
                op.id,
            )
        })
        .map_or(NextOp::Idle, |op| NextOp::Run(op.id))
}

/// As exclusões que já foram junto com a pasta apagada por `done`.
pub fn covered_deletes(ops: &[WriteOp], done: &WriteOp) -> Vec<i64> {
    if done.kind != WriteOpKind::Delete || !done.is_folder {
        return Vec::new();
    }
    ops.iter()
        .filter(|other| {
            other.id != done.id
                && other.kind == WriteOpKind::Delete
                && is_within(&other.path, &done.path)
        })
        .map(|other| other.id)
        .collect()
}

/// Por que uma operação não terminou, do ponto de vista de quem decide.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    InUse,
    Retry,
    Conflict,
    Permanent,
    /// A conta do item não está pronta ([`AccountGate`]).
    Waiting,
}

/// O que fazer com uma operação que falhou.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpFailure {
    /// Fica na fila e tenta de novo depois de `wait` segundos. `report`: aparece como problema.
    /// `rename_again`: a mensagem sugere renomear de novo no computador.
    Retry {
        wait: i64,
        report: bool,
        rename_again: bool,
    },
    /// Sai da fila e aparece como problema.
    Drop,
}

pub fn op_failure(kind: WriteOpKind, failure: FailureKind, attempts: u32) -> OpFailure {
    let wait = retry_wait(attempts);
    match failure {
        // A nuvem já tem esse nome: o PC ficou com o nome novo e a nuvem com o antigo. A operação
        // fica (o nome antigo continua escondido no PC) e tenta de novo (A2); renomear de novo no
        // PC resolve, porque a operação seguinte move o mesmo item.
        FailureKind::Conflict if kind == WriteOpKind::Rename => OpFailure::Retry {
            wait,
            report: true,
            rename_again: true,
        },
        FailureKind::Conflict | FailureKind::Permanent => OpFailure::Drop,
        // O índice da conta está incompleto: espera sem contar como falha nem avisar.
        FailureKind::Waiting => OpFailure::Retry {
            wait: ACCOUNT_WAIT_SECS,
            report: false,
            rename_again: false,
        },
        FailureKind::InUse => OpFailure::Retry {
            wait,
            report: false,
            rename_again: false,
        },
        FailureKind::Retry => OpFailure::Retry {
            wait,
            report: true,
            rename_again: false,
        },
    }
}

/// O que fazer com um renomear guardado, conferindo o disco.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rename {
    /// O Windows aprovou, mas o renomear falhou ou foi desfeito: nada no destino.
    NotDone,
    /// O item continua no lugar antigo.
    StillThere,
    /// Item que a nuvem não tem (ainda não tinha subido): sobe com o nome novo.
    UploadUnderNewName,
    /// Renomear e/ou mover na nuvem. `new_dir`: a pasta nova, quando muda de pasta.
    Move {
        new_name: Option<String>,
        new_dir: Option<String>,
    },
}

/// `target_present`/`source_present`: há algo no disco no destino e no caminho antigo.
/// `has_items`: a nuvem tem algum item para essa operação.
pub fn rename(op: &WriteOp, target_present: bool, source_present: bool, has_items: bool) -> Rename {
    let target = op.target.as_deref().unwrap_or_default();
    if !target_present {
        return Rename::NotDone;
    }
    if key(target) != key(&op.path) && source_present {
        return Rename::StillThere;
    }
    if !has_items {
        return Rename::UploadUnderNewName;
    }
    let (from_dir, from_name) = split_path(&op.path);
    let (to_dir, to_name) = split_path(target);
    Rename::Move {
        new_name: (from_name != to_name).then(|| to_name.to_owned()),
        new_dir: (key(from_dir) != key(to_dir)).then(|| to_dir.to_owned()),
    }
}

/// Depois de mover um arquivo na nuvem: o placeholder volta a ser sincronizado se o conteúdo é
/// o mesmo (renomear tira a marca de sincronizado sem mudar o conteúdo).
pub fn synced_after_rename<E>(
    path: &str,
    local: &LocalItem,
    row: Option<&SyncedFile>,
    item: &DriveItem,
    hash: impl FnOnce() -> Result<Option<String>, E>,
) -> Result<bool, E> {
    if local.size != item.size {
        return Ok(false);
    }
    if local
        .placeholder
        .as_ref()
        .is_some_and(|state| state.in_sync)
    {
        return Ok(true);
    }
    same_as_synced(path, local, row, cloud_hash(item), hash)
}

/// O que fazer com uma exclusão guardada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delete {
    /// Exclusão desfeita (ou o item voltou): nada a fazer.
    StillThere,
    /// Apagar na nuvem os itens nestas posições. Item que o índice não conhece mais já saiu do
    /// Acervo na nuvem (apagado ou movido para fora pelo site): apagar pelo ID mexeria em algo
    /// fora do Acervo.
    Items(Vec<usize>),
}

/// `present`: algo no disco no caminho apagado. `known`: se o índice conhece cada item atingido.
pub fn delete(present: bool, known: &[bool]) -> Delete {
    if present {
        return Delete::StillThere;
    }
    Delete::Items(
        known
            .iter()
            .enumerate()
            .filter(|(_, known)| **known)
            .map(|(index, _)| index)
            .collect(),
    )
}

// ---- Passada da nuvem para o disco ----

/// O que fazer com um item do disco, comparado com o que a pasta deveria ter segundo o índice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reconcile {
    /// Fica como está: arquivo comum (não é do Acervo), protegido, alterado no computador ou já
    /// igual à nuvem.
    Leave,
    /// Pasta que continua na nuvem: olhar dentro.
    Recurse,
    /// Pasta que sumiu da nuvem (apagada, renomeada ou movida): sai do disco, menos o que é só
    /// local ([`tree_child`]).
    RemoveTree,
    /// O conteúdo mudou na nuvem: o placeholder é atualizado e liberado.
    Replace,
    /// Arquivo que sumiu da nuvem: sai do disco.
    Remove,
}

/// `target`: o item com esse nome que a pasta deveria ter. `kept`: o destino de um renomear feito
/// no computador que ainda não chegou à nuvem (o índice não o conhece, e ele seria apagado).
/// `settled`: o item é de conta pronta ([`AccountGate::settled`]); senão o índice pode só estar
/// incompleto, e nada sai nem muda (A7).
pub fn reconcile_item(
    item: &LocalItem,
    target: Option<&Entry>,
    kept: bool,
    settled: bool,
) -> Reconcile {
    let Some(state) = &item.placeholder else {
        return Reconcile::Leave;
    };
    if kept {
        return Reconcile::Leave;
    }
    match (item.is_folder, target) {
        (true, Some(entry)) if entry.is_folder => Reconcile::Recurse,
        // Uma conta ainda não terminou: a pasta pode ser dela. Dentro, os arquivos das contas
        // prontas ainda são conferidos.
        (true, _) if !settled => Reconcile::Recurse,
        (true, _) => Reconcile::RemoveTree,
        // Alterado no computador: não sobrescrever nem apagar.
        (false, _) if !state.in_sync => Reconcile::Leave,
        (false, _) if !settled => Reconcile::Leave,
        (false, Some(entry)) if !entry.is_folder => {
            let changed = item.size != entry.size
                || item.modified_unix != entry.modified_unix
                || !same_item(&state.blob, &entry.blob);
            if changed {
                Reconcile::Replace
            } else {
                Reconcile::Leave
            }
        }
        (false, _) => Reconcile::Remove,
    }
}

/// Dentro de uma pasta que sumiu da nuvem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeChild {
    /// Arquivo ou pasta só local, ou placeholder alterado no computador: fica (e a pasta também).
    Keep,
    Recurse,
    Remove,
}

/// `settled`: como em [`reconcile_item`]; arquivo de conta que não está pronta fica.
pub fn tree_child(item: &LocalItem, settled: bool) -> TreeChild {
    match &item.placeholder {
        None => TreeChild::Keep,
        Some(_) if item.is_folder => TreeChild::Recurse,
        Some(state) if !state.in_sync => TreeChild::Keep,
        Some(_) if !settled => TreeChild::Keep,
        Some(_) => TreeChild::Remove,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mount_backend::{FOLDER_BLOB, encode_blob};
    use mount::{Pin, PlaceholderState};
    use std::convert::Infallible;

    const T0: &str = "2026-01-01T00:00:00Z";
    const T1: &str = "2026-02-01T00:00:00Z";
    const H_A: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAA=";
    const H_B: &str = "SgAAAAAAAAAAAAAAAQAAAAAAAAA=";

    fn t(at: &str) -> i64 {
        parse_rfc3339(at).unwrap()
    }

    /// Placeholder do item `i1` da conta `a1`, criado a partir da nuvem em `base`.
    fn ph(
        name: &str,
        in_sync: bool,
        base: &str,
        mtime: &str,
        size: u64,
        on_disk: u64,
    ) -> LocalItem {
        LocalItem {
            name: name.into(),
            is_folder: false,
            size,
            modified_unix: Some(t(mtime)),
            accessed_unix: None,
            placeholder: Some(PlaceholderState {
                blob: encode_blob("a1", "i1", Some(t(base))),
                on_disk,
                pin: Pin::Unspecified,
                in_sync,
            }),
        }
    }

    fn plain(name: &str, size: u64, mtime: &str) -> LocalItem {
        LocalItem {
            name: name.into(),
            is_folder: false,
            size,
            modified_unix: Some(t(mtime)),
            accessed_unix: None,
            placeholder: None,
        }
    }

    fn folder(name: &str, placeholder: bool) -> LocalItem {
        LocalItem {
            name: name.into(),
            is_folder: true,
            size: 0,
            modified_unix: None,
            accessed_unix: None,
            placeholder: placeholder.then(|| PlaceholderState {
                blob: FOLDER_BLOB.to_vec(),
                on_disk: 0,
                pin: Pin::Unspecified,
                in_sync: true,
            }),
        }
    }

    fn indexed(path: &str, size: u64, modified: &str, quick_xor: Option<&str>) -> IndexedItem {
        IndexedItem {
            account_id: "a1".into(),
            id: "i1".into(),
            name: split_path(path).1.into(),
            is_folder: false,
            size,
            modified_at: Some(modified.into()),
            path: path.into(),
            quick_xor: quick_xor.map(Into::into),
        }
    }

    fn row(
        path: &str,
        size: u64,
        local: &str,
        cloud: &str,
        ctag: &str,
        hash: Option<&str>,
    ) -> SyncedFile {
        SyncedFile {
            path: path.into(),
            account_id: "a1".into(),
            item_id: "i1".into(),
            size,
            local_mtime: Some(t(local)),
            cloud_mtime: Some(t(cloud)),
            ctag: Some(ctag.into()),
            quick_xor: hash.map(Into::into),
        }
    }

    fn cloud(size: u64, modified: &str, ctag: &str, hash: Option<&str>) -> DriveItem {
        serde_json::from_value(serde_json::json!({
            "id": "i1", "name": "a.srm", "size": size,
            "file": { "hashes": { "quickXorHash": hash } },
            "lastModifiedDateTime": modified, "cTag": ctag,
        }))
        .unwrap()
    }

    fn op(id: i64, kind: WriteOpKind, path: &str, target: Option<&str>, folder: bool) -> WriteOp {
        WriteOp {
            id,
            kind,
            path: path.into(),
            target: target.map(Into::into),
            is_folder: folder,
            account_id: (!folder).then(|| "a1".into()),
            item_id: (!folder).then(|| format!("i{id}")),
            held: false,
            created_at: 0,
            next_try_at: 0,
            attempts: 0,
            last_error: None,
        }
    }

    fn hashed(hash: &str) -> impl FnOnce() -> Result<Option<String>, Infallible> + '_ {
        move || Ok(Some(hash.to_owned()))
    }

    fn never() -> impl FnOnce() -> Result<Option<String>, Infallible> {
        || panic!("não devia ler o arquivo")
    }

    fn entry(name: &str, size: u64, modified: &str) -> Entry {
        Entry {
            name: name.into(),
            is_folder: false,
            size,
            modified_unix: Some(t(modified)),
            blob: encode_blob("a1", "i1", Some(t(modified))),
        }
    }

    fn dir_entry(name: &str) -> Entry {
        Entry {
            name: name.into(),
            is_folder: true,
            size: 0,
            modified_unix: None,
            blob: FOLDER_BLOB.to_vec(),
        }
    }

    // ---- 4.1 No PC, com o app aberto ----

    #[test]
    fn pc_aberto_primeiro_passo() {
        let cases: Vec<(&str, Option<LocalItem>, bool, FileStep)> = vec![
            (
                "Criar arquivo",
                Some(plain("a.txt", 3, T0)),
                false,
                FileStep::Plain,
            ),
            (
                "Criar pasta vazia",
                Some(folder("nova", false)),
                false,
                FileStep::QueueChildren,
            ),
            (
                "Pasta do Acervo",
                Some(folder("Jogos", true)),
                false,
                FileStep::Nothing,
            ),
            (
                "Alterar arquivo baixado",
                Some(ph("a.srm", false, T0, T1, 8, 8)),
                false,
                FileStep::Changed,
            ),
            (
                "Placeholder sincronizado",
                Some(ph("a.srm", true, T0, T0, 8, 8)),
                false,
                FileStep::Nothing,
            ),
            (
                "Arquivo ignorado (*.nsp)",
                Some(plain("jogo.nsp", 3, T0)),
                true,
                FileStep::Nothing,
            ),
            ("Apagado antes de subir", None, false, FileStep::Nothing),
        ];
        for (name, local, ignored, expected) in cases {
            assert_eq!(file_step(local.as_ref(), ignored), expected, "{name}");
        }
    }

    #[test]
    fn pc_aberto_arquivo_comum() {
        let item = indexed("Jogos/a.srm", 8, T0, Some(H_A));
        let item_sem_hash = indexed("Jogos/a.srm", 8, T0, None);
        let enviado = row("Jogos/a.srm", 8, T1, T0, "c1", Some(H_A));
        type Case<'a> = (
            &'a str,
            LocalItem,
            Vec<IndexedItem>,
            Option<SyncedFile>,
            Option<&'a str>,
            Plain,
        );
        let cases: Vec<Case> = vec![
            (
                "Criar arquivo (nada no índice)",
                plain("a.srm", 8, T1),
                vec![],
                None,
                None,
                Plain::UploadNew,
            ),
            (
                "Copiar arquivo de nuvem dentro do Acervo (outro nome, nada no índice)",
                plain("a - Cópia.srm", 8, T0),
                vec![],
                None,
                None,
                Plain::UploadNew,
            ),
            (
                "Salvar trocando o arquivo inteiro, mesma data e tamanho (C3)",
                plain("a.srm", 8, T1),
                vec![item.clone()],
                Some(enviado.clone()),
                Some(H_B),
                Plain::AdoptAsChange(item.clone()),
            ),
            (
                "Salvar trocando o arquivo inteiro, tamanho novo (C3)",
                plain("a.srm", 9, T1),
                vec![item.clone()],
                Some(enviado.clone()),
                None,
                Plain::AdoptAsChange(item.clone()),
            ),
            (
                "Trocado por inteiro sem registro: outra versão sobe como nova",
                plain("a.srm", 9, T1),
                vec![item.clone()],
                None,
                None,
                Plain::UploadNew,
            ),
            (
                "Trocado por inteiro e a nuvem também mudou",
                plain("a.srm", 9, T1),
                vec![indexed("Jogos/a.srm", 8, T1, Some(H_B))],
                Some(enviado.clone()),
                None,
                Plain::UploadNew,
            ),
            (
                "Mesma data e tamanho da nuvem, conteúdo diferente (C1)",
                plain("a.srm", 8, T0),
                vec![item.clone()],
                None,
                Some(H_B),
                Plain::UploadNew,
            ),
            (
                "Dois itens de contas diferentes no mesmo caminho",
                plain("a.srm", 8, T0),
                vec![
                    item.clone(),
                    IndexedItem {
                        account_id: "a2".into(),
                        ..item.clone()
                    },
                ],
                None,
                None,
                Plain::UploadNew,
            ),
            (
                "Sem hash na nuvem, mesma data e tamanho (baixado e desfeito)",
                plain("a.srm", 8, T0),
                vec![item_sem_hash.clone()],
                None,
                None,
                Plain::Reclaim(item_sem_hash.clone()),
            ),
        ];
        for (name, local, items, row, hash, expected) in cases {
            let result = plain_file(&local, &items, row.as_ref(), || {
                Ok::<_, Infallible>(Some(hash.expect("hash pedido sem precisar").to_owned()))
            });
            assert_eq!(result.unwrap(), expected, "{name}");
        }
    }

    #[test]
    fn pc_aberto_alterar_arquivo() {
        let base = Some(t(T0));
        let sync = row("a.srm", 8, T0, T0, "c1", Some(H_A));
        type Case<'a> = (
            &'a str,
            LocalItem,
            Option<SyncedFile>,
            Option<DriveItem>,
            Option<&'a str>,
            Changed,
        );
        let cases: Vec<Case> = vec![
            (
                "Alterar arquivo baixado",
                ph("a.srm", false, T0, T1, 9, 9),
                Some(sync.clone()),
                Some(cloud(8, T0, "c1", Some(H_A))),
                None,
                Changed::Replace,
            ),
            (
                "Alterar mantendo data e tamanho, gravando no lugar (C1)",
                ph("a.srm", false, T0, T0, 8, 8),
                Some(sync.clone()),
                Some(cloud(8, T0, "c1", Some(H_A))),
                Some(H_B),
                Changed::Replace,
            ),
            (
                "Renomear sem alterar: só volta a ser sincronizado",
                ph("a.srm", false, T0, T0, 8, 8),
                Some(sync.clone()),
                Some(cloud(8, T1, "c1", Some(H_A))),
                Some(H_A),
                Changed::MarkSynced,
            ),
            (
                "Sem registro, data do placeholder igual e nem tudo no disco",
                ph("a.srm", false, T0, T0, 8, 2),
                None,
                Some(cloud(8, T0, "c1", Some(H_A))),
                None,
                Changed::MarkSynced,
            ),
            (
                "Sem hash para conferir: sobe de novo",
                ph("a.srm", false, T0, T0, 8, 8),
                None,
                Some(cloud(8, T0, "c1", None)),
                None,
                Changed::Replace,
            ),
            (
                "Mudou nos dois lados (cTag diferente)",
                ph("a.srm", false, T0, T1, 9, 9),
                Some(sync.clone()),
                Some(cloud(8, T1, "c2", Some(H_B))),
                None,
                Changed::Conflict,
            ),
            (
                "Mudou nos dois lados, sem registro (data da nuvem diferente)",
                ph("a.srm", false, T0, T1, 9, 9),
                None,
                Some(cloud(8, T1, "c2", Some(H_B))),
                None,
                Changed::Conflict,
            ),
            (
                "Renomeado e alterado antes de o renomear chegar à nuvem (linha do download)",
                ph("a.srm", false, T0, T1, 9, 9),
                Some(SyncedFile {
                    ctag: None,
                    ..sync.clone()
                }),
                Some(cloud(8, T1, "c1", Some(H_A))),
                None,
                Changed::Replace,
            ),
            (
                "Alterado nos dois lados, linha do download (hash da nuvem diferente)",
                ph("a.srm", false, T0, T1, 9, 9),
                Some(SyncedFile {
                    ctag: None,
                    ..sync.clone()
                }),
                Some(cloud(8, T1, "c2", Some(H_B))),
                None,
                Changed::Conflict,
            ),
            (
                "Apagado na nuvem enquanto era alterado",
                ph("a.srm", false, T0, T1, 9, 9),
                Some(sync.clone()),
                None,
                None,
                Changed::UploadAsNew,
            ),
        ];
        for (name, local, row, item, hash, expected) in cases {
            let row = valid_row(&local, row);
            let result = changed_file("a.srm", &local, row.as_ref(), base, item.as_ref(), || {
                Ok::<_, Infallible>(Some(hash.expect("hash pedido sem precisar").to_owned()))
            });
            assert_eq!(result.unwrap(), expected, "{name}");
        }
    }

    #[test]
    fn pc_aberto_parcial_nao_e_alteracao() {
        // Data diferente com só parte no disco: nenhum programa gravou.
        assert!(changed_is_partial(&ph("a.zip", false, T0, T1, 8, 2), None));
        // Inteiro no disco: alteração de verdade.
        assert!(!changed_is_partial(&ph("a.zip", false, T0, T1, 8, 8), None));
        // Parcial, mas data igual: segue para conferir com a nuvem.
        assert!(!changed_is_partial(&ph("a.zip", false, T0, T0, 8, 2), None));
    }

    #[test]
    fn registro_vale_so_para_a_mesma_versao() {
        let local = ph("a.srm", false, T0, T0, 8, 8);
        let sync = row("a.srm", 8, T0, T0, "c1", None);
        assert!(valid_row(&local, Some(sync.clone())).is_some());
        let outro_item = SyncedFile {
            item_id: "i9".into(),
            ..sync.clone()
        };
        assert!(valid_row(&local, Some(outro_item)).is_none());
        let outra_versao = SyncedFile {
            cloud_mtime: Some(t(T1)),
            ..sync
        };
        assert!(valid_row(&local, Some(outra_versao)).is_none());
    }

    #[test]
    fn pc_aberto_renomear() {
        let cases: Vec<(&str, WriteOp, bool, bool, bool, Rename)> = vec![
            (
                "Renomear arquivo",
                op(
                    1,
                    WriteOpKind::Rename,
                    "Jogos/a.zip",
                    Some("Jogos/b.zip"),
                    false,
                ),
                true,
                false,
                true,
                Rename::Move {
                    new_name: Some("b.zip".into()),
                    new_dir: None,
                },
            ),
            (
                "Mover arquivo para outra pasta",
                op(
                    1,
                    WriteOpKind::Rename,
                    "Jogos/gb/a.zip",
                    Some("Jogos/gba/a.zip"),
                    false,
                ),
                true,
                false,
                true,
                Rename::Move {
                    new_name: None,
                    new_dir: Some("Jogos/gba".into()),
                },
            ),
            (
                "Renomear só maiúsculas",
                op(
                    1,
                    WriteOpKind::Rename,
                    "Jogos/a.zip",
                    Some("Jogos/A.zip"),
                    false,
                ),
                true,
                true,
                true,
                Rename::Move {
                    new_name: Some("A.zip".into()),
                    new_dir: None,
                },
            ),
            (
                "Renomear pasta",
                op(
                    1,
                    WriteOpKind::Rename,
                    "Jogos/ps2",
                    Some("Jogos/PS2 roms"),
                    true,
                ),
                true,
                false,
                true,
                Rename::Move {
                    new_name: Some("PS2 roms".into()),
                    new_dir: None,
                },
            ),
            (
                "Renomear aprovado que falhou no disco",
                op(
                    1,
                    WriteOpKind::Rename,
                    "Jogos/a.zip",
                    Some("Jogos/b.zip"),
                    false,
                ),
                false,
                true,
                true,
                Rename::NotDone,
            ),
            (
                "O item continua no lugar antigo",
                op(
                    1,
                    WriteOpKind::Rename,
                    "Jogos/a.zip",
                    Some("Jogos/b.zip"),
                    false,
                ),
                true,
                true,
                true,
                Rename::StillThere,
            ),
            (
                "Renomear algo que ainda não tinha subido",
                op(
                    1,
                    WriteOpKind::Rename,
                    "Jogos/a.zip",
                    Some("Jogos/b.zip"),
                    false,
                ),
                true,
                false,
                false,
                Rename::UploadUnderNewName,
            ),
        ];
        for (name, op, target, source, items, expected) in cases {
            assert_eq!(rename(&op, target, source, items), expected, "{name}");
        }
    }

    #[test]
    fn pc_aberto_sincronizado_depois_de_renomear() {
        let sync = row("b.srm", 8, T0, T0, "c1", Some(H_A));
        let item = cloud(8, T1, "c1", Some(H_A));
        let marcado = ph("b.srm", true, T0, T0, 8, 8);
        assert!(synced_after_rename("b.srm", &marcado, None, &item, never()).unwrap());
        let sem_marca = ph("b.srm", false, T0, T0, 8, 8);
        let row = valid_row(&sem_marca, Some(sync));
        assert!(
            synced_after_rename("b.srm", &sem_marca, row.as_ref(), &item, hashed(H_A)).unwrap()
        );
        assert!(
            !synced_after_rename("b.srm", &sem_marca, row.as_ref(), &item, hashed(H_B)).unwrap()
        );
        let maior = ph("b.srm", true, T0, T0, 9, 9);
        assert!(!synced_after_rename("b.srm", &maior, None, &item, never()).unwrap());
    }

    #[test]
    fn pc_aberto_apagar() {
        assert_eq!(
            delete(false, &[true]),
            Delete::Items(vec![0]),
            "Apagar arquivo"
        );
        assert_eq!(
            delete(false, &[true, true]),
            Delete::Items(vec![0, 1]),
            "Apagar pasta que existe em duas contas"
        );
        assert_eq!(
            delete(true, &[true]),
            Delete::StillThere,
            "Exclusão desfeita pelo Windows"
        );
        assert_eq!(
            delete(false, &[false]),
            Delete::Items(vec![]),
            "Item que já saiu do Acervo na nuvem (A4)"
        );
    }

    #[test]
    fn pc_aberto_fila_de_operacoes() {
        let one = |_: &WriteOp| (1, 10);
        let ops = vec![
            op(1, WriteOpKind::Delete, "Jogos/velha", None, true),
            op(
                2,
                WriteOpKind::Rename,
                "Jogos/velha/a.zip",
                Some("Jogos/a.zip"),
                false,
            ),
        ];
        assert_eq!(
            next_op(&ops, &[], &[], 10, 3, one),
            NextOp::Run(2),
            "Renomear antes de apagar"
        );
        let deletes = vec![
            op(1, WriteOpKind::Delete, "Jogos/gb/b.zip", None, false),
            op(2, WriteOpKind::Delete, "Jogos/gb", None, true),
        ];
        assert_eq!(
            next_op(&deletes, &[], &[], 10, 3, one),
            NextOp::Run(2),
            "Pasta mais de fora primeiro"
        );
        assert_eq!(
            next_op(&deletes, &[], &["Jogos/gb/b.zip".into()], 10, 3, one),
            NextOp::Idle,
            "Espera o envio de um arquivo da pasta"
        );
        let new = vec![WriteOp {
            created_at: 9,
            ..op(1, WriteOpKind::Delete, "a.zip", None, false)
        }];
        assert_eq!(
            next_op(&new, &[], &[], 10, 3, one),
            NextOp::Idle,
            "Espera o disco assentar"
        );
        let many: Vec<WriteOp> = (1..=51)
            .map(|id| {
                op(
                    id,
                    WriteOpKind::Delete,
                    &format!("Jogos/{id}.zip"),
                    None,
                    false,
                )
            })
            .collect();
        assert_eq!(
            next_op(&many, &[], &[], 10, 3, one),
            NextOp::Hold {
                ids: (1..=51).collect(),
                files: 51,
                bytes: 510
            },
            "Mais de 50 arquivos pedem confirmação"
        );
        let confirmed: Vec<i64> = (1..=51).collect();
        assert_eq!(
            next_op(&many, &confirmed, &[], 10, 3, one),
            NextOp::Run(1),
            "Exclusões confirmadas seguem"
        );
        let grande = vec![op(1, WriteOpKind::Delete, "Jogos/ps2", None, true)];
        assert!(
            matches!(
                next_op(&grande, &[], &[], 10, 3, |_| (3, 6 << 30)),
                NextOp::Hold { .. }
            ),
            "Mais de 5 GB pedem confirmação"
        );
        let held = vec![WriteOp {
            held: true,
            ..op(1, WriteOpKind::Delete, "a.zip", None, false)
        }];
        assert_eq!(
            next_op(&held, &[], &[], 10, 3, one),
            NextOp::Idle,
            "Retida esperando a pessoa"
        );
    }

    #[test]
    fn pc_aberto_falhas_da_fila() {
        assert_eq!(
            op_failure(WriteOpKind::Rename, FailureKind::Conflict, 0),
            OpFailure::Retry {
                wait: 30,
                report: true,
                rename_again: true
            },
            "Renomear recusado pela nuvem fica na fila (A2)"
        );
        assert_eq!(
            op_failure(WriteOpKind::Delete, FailureKind::Conflict, 0),
            OpFailure::Drop
        );
        assert_eq!(
            op_failure(WriteOpKind::Delete, FailureKind::Permanent, 3),
            OpFailure::Drop
        );
        assert_eq!(
            op_failure(WriteOpKind::Delete, FailureKind::InUse, 1),
            OpFailure::Retry {
                wait: 60,
                report: false,
                rename_again: false
            }
        );
        assert_eq!(
            op_failure(WriteOpKind::Rename, FailureKind::Retry, 20),
            OpFailure::Retry {
                wait: 3600,
                report: true,
                rename_again: false
            },
            "Sem internet: tenta de novo, no máximo a cada hora"
        );
        let ops = vec![
            op(1, WriteOpKind::Delete, "Jogos/gb", None, true),
            op(2, WriteOpKind::Delete, "Jogos/GB/a.zip", None, false),
            op(3, WriteOpKind::Delete, "Jogos/gba/b.zip", None, false),
        ];
        assert_eq!(
            covered_deletes(&ops, &ops[0]),
            [2],
            "O que estava dentro foi junto"
        );
        assert!(covered_deletes(&ops, &ops[1]).is_empty());
    }

    // ---- 4.2 No PC, com o app fechado ou desconectado ----

    #[test]
    fn pc_fechado_mover() {
        let known = indexed("Jogos/ps2/a.iso", 8, T0, None);
        let moved = "Jogos/ps2/roms/a.iso";
        assert!(is_unseen_move(moved, &known), "Mover/renomear arquivo");
        assert!(!is_unseen_move("jogos/PS2/A.iso", &known), "Mesmo caminho");
        let duplicate = ph("a.iso", true, T0, T0, 8, 0);
        let other = LocalItem {
            placeholder: Some(PlaceholderState {
                blob: encode_blob("a1", "i9", Some(t(T0))),
                ..duplicate.placeholder.clone().unwrap()
            }),
            ..duplicate.clone()
        };
        let delete_same = op(7, WriteOpKind::Delete, "Jogos/ps2/a.iso", None, false);
        let delete_same = WriteOp {
            item_id: Some("i1".into()),
            ..delete_same
        };
        let delete_by_path = WriteOp {
            account_id: None,
            item_id: None,
            ..op(8, WriteOpKind::Delete, "jogos/ps2/A.iso", None, false)
        };
        let unrelated = op(9, WriteOpKind::Delete, "Jogos/outro.iso", None, false);
        let rename_same = WriteOp {
            item_id: Some("i1".into()),
            ..op(5, WriteOpKind::Rename, "x", Some("y"), false)
        };
        let rename_to_here = op(6, WriteOpKind::Rename, "z", Some(moved), false);
        type Case<'a> = (&'a str, Vec<WriteOp>, bool, Option<LocalItem>, Move);
        let cases: Vec<Case> = vec![
            (
                "Movido, lugar antigo vazio",
                vec![],
                false,
                None,
                Move::Adopt {
                    remove_duplicate: false,
                    drop: vec![],
                },
            ),
            (
                "Movido, o Windows recriou o duplicado e anotou a exclusão",
                vec![delete_same, delete_by_path, unrelated],
                false,
                Some(duplicate.clone()),
                Move::Adopt {
                    remove_duplicate: true,
                    drop: vec![7, 8],
                },
            ),
            (
                "Já anotado pelo mesmo item",
                vec![rename_same],
                false,
                None,
                Move::AlreadyQueued,
            ),
            (
                "Já anotado para este destino",
                vec![rename_to_here],
                false,
                None,
                Move::AlreadyQueued,
            ),
            (
                "Destino já usado por outro item",
                vec![],
                true,
                None,
                Move::TargetTaken,
            ),
            (
                "Lugar antigo com outro arquivo",
                vec![],
                false,
                Some(other),
                Move::OldPlaceTaken,
            ),
            (
                "Lugar antigo com arquivo comum",
                vec![],
                false,
                Some(plain("a.iso", 8, T0)),
                Move::OldPlaceTaken,
            ),
        ];
        for (name, ops, taken, old, expected) in cases {
            assert_eq!(
                unseen_move(moved, "a1", "i1", &known, &ops, taken, old.as_ref()),
                expected,
                "{name}"
            );
        }
    }

    #[test]
    fn pc_fechado_reinstalar_e_falha_depois_do_envio() {
        let item = indexed("Jogos/a.srm", 8, T0, Some(H_A));
        assert_eq!(
            plain_file(
                &plain("a.srm", 8, T1),
                std::slice::from_ref(&item),
                None,
                hashed(H_A)
            )
            .unwrap(),
            Plain::Reclaim(item.clone()),
            "Reinstalar: baixado com o mesmo hash é religado"
        );
        assert_eq!(
            plain_file(
                &plain("a.srm", 8, T1),
                std::slice::from_ref(&item),
                None,
                hashed(H_B)
            )
            .unwrap(),
            Plain::UploadNew,
            "Reinstalar: arquivo diferente da nuvem não é religado"
        );
        let sem_hash = indexed("Jogos/a.srm", 8, T0, None);
        let enviado = row("Jogos/a.srm", 8, T1, T0, "c1", None);
        assert_eq!(
            plain_file(
                &plain("a.srm", 8, T1),
                std::slice::from_ref(&sem_hash),
                Some(&enviado),
                never()
            )
            .unwrap(),
            Plain::Reclaim(sem_hash),
            "O app parou entre o envio e a conversão (A3)"
        );
    }

    // ---- 4.3 Na nuvem ----

    #[test]
    fn nuvem_para_o_disco() {
        let sync = ph("a.srm", true, T0, T0, 8, 0);
        let alterado = ph("a.srm", false, T0, T1, 9, 9);
        let cases: Vec<(&str, LocalItem, Option<Entry>, bool, Reconcile)> = vec![
            (
                "Nada mudou",
                sync.clone(),
                Some(entry("a.srm", 8, T0)),
                false,
                Reconcile::Leave,
            ),
            (
                "Alterar",
                sync.clone(),
                Some(entry("a.srm", 9, T1)),
                false,
                Reconcile::Replace,
            ),
            (
                "Alterar com o arquivo alterado no PC",
                alterado.clone(),
                Some(entry("a.srm", 9, T1)),
                false,
                Reconcile::Leave,
            ),
            (
                "Apagar arquivo",
                sync.clone(),
                None,
                false,
                Reconcile::Remove,
            ),
            (
                "Apagar arquivo alterado no PC",
                alterado,
                None,
                false,
                Reconcile::Leave,
            ),
            (
                "Arquivo comum",
                plain("a.srm", 8, T0),
                None,
                false,
                Reconcile::Leave,
            ),
            (
                "Destino de renomear ainda não enviado",
                sync.clone(),
                None,
                true,
                Reconcile::Leave,
            ),
            (
                "Pasta continua",
                folder("gb", true),
                Some(dir_entry("gb")),
                false,
                Reconcile::Recurse,
            ),
            (
                "Apagar ou renomear pasta",
                folder("gb", true),
                None,
                false,
                Reconcile::RemoveTree,
            ),
            (
                "Pasta virou arquivo",
                folder("gb", true),
                Some(entry("gb", 1, T0)),
                false,
                Reconcile::RemoveTree,
            ),
            (
                "Arquivo virou pasta",
                sync,
                Some(dir_entry("a.srm")),
                false,
                Reconcile::Remove,
            ),
            (
                "Pasta comum",
                folder("nova", false),
                None,
                false,
                Reconcile::Leave,
            ),
        ];
        for (name, item, target, kept, expected) in cases {
            assert_eq!(
                reconcile_item(&item, target.as_ref(), kept, true),
                expected,
                "{name}"
            );
        }
    }

    #[test]
    fn nuvem_pasta_apagada_com_arquivo_local() {
        assert_eq!(
            tree_child(&plain("a.srm", 8, T0), true),
            TreeChild::Keep,
            "Arquivo só local fica"
        );
        assert_eq!(
            tree_child(&ph("a.srm", false, T0, T1, 9, 9), true),
            TreeChild::Keep
        );
        assert_eq!(
            tree_child(&ph("a.zip", true, T0, T0, 8, 0), true),
            TreeChild::Remove
        );
        assert_eq!(tree_child(&folder("sub", true), true), TreeChild::Recurse);
        assert_eq!(tree_child(&folder("sub", false), true), TreeChild::Keep);
    }

    // ---- A7: contas que não estão prontas ----

    fn gate(phases: &[(&str, AccountPhase)]) -> AccountGate {
        let phases: HashMap<String, AccountPhase> = phases
            .iter()
            .map(|(id, phase)| ((*id).to_owned(), *phase))
            .collect();
        AccountGate::new(["a1", "a2"], &phases)
    }

    #[test]
    fn conta_que_nao_esta_pronta_nao_perde_nada() {
        let sync = ph("a.srm", true, T0, T0, 8, 8);
        let cases = [
            ("Ressincronizando", AccountPhase::Resync),
            ("Pasta-base sumida", AccountPhase::BaseMissing),
            ("Primeira listagem", AccountPhase::First),
        ];
        for (name, phase) in cases {
            let gate = gate(&[("a1", phase), ("a2", AccountPhase::Ready)]);
            assert!(!gate.ready("a1"), "{name}");
            assert!(!gate.settled(&sync), "{name}");
            // O índice da conta está incompleto: o arquivo não sai nem é trocado.
            assert_eq!(
                reconcile_item(&sync, None, false, gate.settled(&sync)),
                Reconcile::Leave,
                "{name}: apagar"
            );
            assert_eq!(
                reconcile_item(
                    &sync,
                    Some(&entry("a.srm", 9, T1)),
                    false,
                    gate.settled(&sync)
                ),
                Reconcile::Leave,
                "{name}: alterar"
            );
            assert_eq!(
                tree_child(&sync, gate.settled(&sync)),
                TreeChild::Keep,
                "{name}: dentro de pasta apagada"
            );
            // A pasta que sumiu do índice pode ser dela: não sai, mas o que é das contas prontas
            // lá dentro ainda é conferido.
            let pasta = folder("gb", true);
            assert_eq!(
                reconcile_item(&pasta, None, false, gate.settled(&pasta)),
                Reconcile::Recurse,
                "{name}: pasta"
            );
        }

        // Conta pronta, e conta desconectada (o que é dela sai da pasta).
        let gate = gate(&[("a1", AccountPhase::Ready), ("a2", AccountPhase::Ready)]);
        assert!(gate.settled(&sync) && gate.all_ready());
        assert!(gate.ready("removida"));
        assert_eq!(
            reconcile_item(&sync, None, false, gate.settled(&sync)),
            Reconcile::Remove
        );
        // Sem fase gravada = primeira listagem.
        assert!(!AccountGate::new(["a1"], &HashMap::new()).ready("a1"));
    }

    #[test]
    fn arquivo_novo_espera_a_conta_que_tem_a_pasta() {
        // (pronta, profundidade do caminho já existente)
        type Case = (&'static str, Vec<(bool, usize)>, NewFileGate);
        let cases: Vec<Case> = vec![
            (
                "Todas prontas",
                vec![(true, 2), (true, 0)],
                NewFileGate::Choose(vec![0, 1]),
            ),
            (
                "A pasta só existe na conta ressincronizando",
                vec![(true, 0), (false, 2)],
                NewFileGate::Wait,
            ),
            (
                "A conta parada tem menos da pasta",
                vec![(true, 2), (false, 1)],
                NewFileGate::Choose(vec![0]),
            ),
            (
                "Empate entre pronta e parada",
                vec![(true, 1), (false, 1)],
                NewFileGate::Choose(vec![0]),
            ),
            ("Nenhuma pronta", vec![(false, 0)], NewFileGate::Wait),
            ("Nenhuma conta", vec![], NewFileGate::Wait),
        ];
        for (name, depths, expected) in cases {
            assert_eq!(new_file_gate(&depths), expected, "{name}");
        }
    }

    #[test]
    fn operacao_de_conta_parada_espera_sem_virar_problema() {
        for kind in [WriteOpKind::Rename, WriteOpKind::Delete] {
            assert_eq!(
                op_failure(kind, FailureKind::Waiting, 6),
                OpFailure::Retry {
                    wait: ACCOUNT_WAIT_SECS,
                    report: false,
                    rename_again: false
                }
            );
        }
    }

    // ---- Funções que vieram do writer ----

    #[test]
    fn cloud_change_uses_the_content_tag_when_there_is_one() {
        let sync = row("a.srm", 8, T0, T0, "c1", None);
        // Renomear na nuvem muda a data, não a cTag.
        assert!(!cloud_changed(
            Some(&sync),
            &cloud(8, T1, "c1", None),
            Some(t(T0))
        ));
        assert!(cloud_changed(
            Some(&sync),
            &cloud(8, T0, "c2", None),
            Some(t(T0))
        ));
        // Registro sem cTag (de um download): pelo hash. Renomeado na nuvem, mesmo conteúdo.
        let baixado = SyncedFile {
            ctag: None,
            quick_xor: Some("h1".into()),
            ..sync.clone()
        };
        assert!(!cloud_changed(
            Some(&baixado),
            &cloud(8, T1, "c9", Some("h1")),
            Some(t(T0))
        ));
        // Alterado de verdade na nuvem.
        assert!(cloud_changed(
            Some(&baixado),
            &cloud(8, T1, "c9", Some("h2")),
            Some(t(T0))
        ));
        // Sem cTag e sem hash: pela data da linha.
        let sem_ctag = SyncedFile {
            ctag: None,
            ..sync.clone()
        };
        assert!(cloud_changed(
            Some(&sem_ctag),
            &cloud(8, T1, "c1", None),
            Some(t(T0))
        ));
        assert!(!cloud_changed(
            Some(&sem_ctag),
            &cloud(8, T0, "c1", None),
            Some(t(T0))
        ));
        // Sem registro: pela data do placeholder.
        assert!(cloud_changed(None, &cloud(8, T1, "c1", None), Some(t(T0))));
        assert!(!cloud_changed(None, &cloud(8, T0, "c1", None), Some(t(T0))));
        assert!(!cloud_changed(None, &cloud(8, T1, "c1", None), None));
    }

    #[test]
    fn same_metadata_prefers_the_recorded_state() {
        let local = ph("a.srm", false, T0, T1, 8, 8);
        assert!(!same_metadata(&local, None));
        assert!(same_metadata(
            &local,
            Some(&row("a.srm", 8, T1, T0, "c1", None))
        ));
        assert!(!same_metadata(
            &local,
            Some(&row("a.srm", 9, T1, T0, "c1", None))
        ));
    }

    #[test]
    fn deletes_inside_another_delete_count_once() {
        let paths: Vec<String> = [
            "Jogos/gb",
            "Jogos/gb/a.zip",
            "Jogos/GB/b.zip",
            "Livros/x.pdf",
        ]
        .iter()
        .map(|path| (*path).to_owned())
        .collect();
        assert_eq!(top_level_deletes(&paths), [0, 3]);
        let same: Vec<String> = vec!["a".into(), "A".into()];
        assert_eq!(top_level_deletes(&same), [0]);
    }

    #[test]
    fn within_ignores_case_and_partial_names() {
        assert!(is_within("Jogos/GB/a.zip", "jogos/gb"));
        assert!(is_within("Jogos", "jogos"));
        assert!(!is_within("Jogos/gba/a.zip", "Jogos/gb"));
    }
}
