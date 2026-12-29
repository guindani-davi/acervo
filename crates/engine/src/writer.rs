//! A escrita (fase 4): o que muda dentro da pasta do Acervo vai para a nuvem.
//!
//! - Arquivo novo ou alterado: o Windows avisa ([`WriteService::note_changed`]); depois de uns
//!   segundos sem mudança e sem nenhum programa gravando, o arquivo sobe. Arquivo novo vai para a
//!   conta que já tem a pasta (entre essas, a de mais espaço livre) e depois vira placeholder.
//! - Renomear, mover e apagar: o Windows pede aprovação ([`WriteService::request_rename`],
//!   [`WriteService::request_delete`]). A operação fica guardada no índice e só vai para a nuvem
//!   depois de conferir que o disco ficou mesmo daquele jeito (o Windows pode desfazer uma
//!   exclusão, e um renomear aprovado pode falhar).
//! - Exclusões juntas que passam do limite esperam confirmação na tela Início.
//!
//! Uma operação por vez, numa thread própria. Sem internet, nada se perde: os avisos de arquivo
//! são refeitos ao abrir (a pasta é percorrida) e renomear/apagar ficam no índice.

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Seek, SeekFrom};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use graph::{DriveItem, GraphError, SIMPLE_UPLOAD_MAX, UploadProgress};
use mount::{BackendError, Entry, LocalItem, MountError, MountHandle, RenameTarget};
use tokio::runtime::Handle;

use crate::accounts::AccountService;
use crate::activity::{ActivityLog, NewTransfer};
use crate::config::ConfigStore;
use crate::dto::{HeldDelete, TransferDirection, WriteProblem, WriteStatus};
use crate::error::EngineError;
use crate::hash;
use crate::index::{Index, NewWriteOp, SavedUpload, SyncedFile, WriteOp, WriteOpKind, key};
use crate::mount_backend::{
    FOLDER_BLOB, decode_blob, decode_blob_full, encode_blob, format_rfc3339, parse_rfc3339,
};
use crate::sync::SyncObserver;
use crate::write_rules::{
    Candidate, IgnoreList, RESERVE_BYTES, choose_account, conflict_name, needs_confirmation,
    split_path,
};

/// Quanto tempo um arquivo precisa ficar sem mudança antes de subir.
const SETTLE: Duration = Duration::from_secs(5);

/// Quanto tempo renomear/apagar esperam antes de conferir o disco, em segundos.
const OP_SETTLE_SECS: i64 = 3;

/// Nova tentativa depois de falha de rede, em segundos (dobra a cada falha, até 1 h).
const RETRY_SECS: i64 = 30;
const RETRY_MAX_SECS: i64 = 3600;

/// Arquivo em uso: tenta de novo depois disto.
const BUSY_WAIT: Duration = Duration::from_secs(10);

/// Bloco de upload: múltiplo de 320 KiB, como o OneDrive exige (no máximo 60 MiB). Blocos
/// grandes gastam menos idas e voltas; cada envio em andamento guarda um bloco na memória.
const CHUNK: usize = 128 * 320 * 1024;

/// Arquivos subindo ao mesmo tempo. Renomear e apagar têm uma thread só para eles e não esperam
/// os envios.
const UPLOAD_WORKERS: usize = 3;

/// No máximo tantos arquivos grandes sobem juntos: sempre sobra uma vaga para os pequenos (um
/// `.srm` novo não espera horas atrás de um jogo de vários GB).
const MAX_BIG_UPLOADS: usize = 2;

/// Até este tamanho o arquivo é "pequeno" e passa na frente.
const SMALL_MAX: u64 = 64 << 20;

/// Espaço livre de cada conta é perguntado de novo depois disto.
const QUOTA_TTL: Duration = Duration::from_secs(60);

/// Problemas guardados para a interface.
const PROBLEMS: usize = 50;

pub struct WriteService {
    index: Arc<Index>,
    config: Arc<ConfigStore>,
    accounts: Arc<AccountService>,
    activity: Arc<ActivityLog>,
    observer: Arc<dyn SyncObserver>,
    state: Mutex<State>,
    wake: Condvar,
}

#[derive(Default)]
struct State {
    running: Option<Running>,
    /// Caminhos que mudaram no disco: chave sem maiúsculas → (caminho, não antes de).
    dirty: HashMap<String, (String, Instant)>,
    /// Arquivos subindo agora (um por thread de envio) e se cada um é grande.
    uploading: Vec<(String, bool)>,
    /// Renomear/apagar sendo feito agora.
    current_op: Option<String>,
    /// As exclusões pendentes na última procura por movimentos sem aviso: procura de novo
    /// quando muda.
    move_scan_for: Option<Vec<i64>>,
    problems: VecDeque<WriteProblem>,
    quotas: HashMap<String, (u64, Instant)>,
    /// O índice mudou por causa da escrita: avisar as telas quando a fila esvaziar.
    library_dirty: bool,
    /// Muda a cada `start`, para uma thread antiga saber que deve parar.
    generation: u64,
    /// Pausado pela bandeja: as mudanças se acumulam e nada vai para a nuvem.
    paused: bool,
}

/// Um arquivo da fila pronto para subir.
struct Ready {
    key: String,
    path: String,
    not_before: Instant,
    big: bool,
}

/// Qual arquivo sobe agora: os pequenos primeiro, do mais antigo para o mais novo; um grande só
/// se houver vaga para grandes (sempre sobra uma thread para os pequenos).
fn pick_upload(ready: &[&Ready], big_running: usize) -> Option<usize> {
    let oldest = |big: bool| {
        ready
            .iter()
            .enumerate()
            .filter(|(_, ready)| ready.big == big)
            .min_by_key(|(_, ready)| ready.not_before)
            .map(|(index, _)| index)
    };
    oldest(false).or_else(|| {
        if big_running < MAX_BIG_UPLOADS {
            oldest(true)
        } else {
            None
        }
    })
}

/// O que cada thread da escrita atende.
#[derive(Clone, Copy)]
enum Lane {
    /// Renomear/mover e apagar.
    Ops,
    /// Arquivos novos e alterados.
    Files,
}

#[derive(Clone)]
struct Running {
    handle: Arc<MountHandle>,
    runtime: Handle,
}

/// Por que uma operação não terminou.
#[derive(Debug)]
enum Failure {
    /// Algum programa está com o arquivo aberto.
    InUse,
    /// Rede, limite do OneDrive, login: tentar de novo depois.
    Retry(String),
    /// Já existe um item com esse nome, ou o item mudou na nuvem desde a última leitura.
    Conflict(String),
    /// Não adianta repetir sem a pessoa mudar algo (sem espaço, item sumiu...).
    Permanent(String),
}

impl Failure {
    fn message(&self) -> String {
        match self {
            Self::InUse => "o arquivo está em uso".into(),
            Self::Retry(message) | Self::Conflict(message) | Self::Permanent(message) => {
                message.clone()
            }
        }
    }
}

impl From<GraphError> for Failure {
    fn from(error: GraphError) -> Self {
        match error {
            GraphError::Conflict(_) => Self::Conflict(error.to_string()),
            GraphError::InsufficientStorage | GraphError::NotFound(_) => {
                Self::Permanent(error.to_string())
            }
            GraphError::Api { status, .. } if (400..500).contains(&status) && status != 429 => {
                Self::Permanent(error.to_string())
            }
            other => Self::Retry(other.to_string()),
        }
    }
}

impl From<EngineError> for Failure {
    fn from(error: EngineError) -> Self {
        match error {
            EngineError::Graph(error) => error.into(),
            EngineError::NeedsLogin => Self::Retry("a conta precisa entrar de novo".into()),
            other => Self::Retry(other.to_string()),
        }
    }
}

impl From<MountError> for Failure {
    fn from(error: MountError) -> Self {
        match error {
            MountError::InUse => Self::InUse,
            other => Self::Retry(other.to_string()),
        }
    }
}

impl From<std::io::Error> for Failure {
    fn from(error: std::io::Error) -> Self {
        // Compartilhamento negado: alguém está gravando.
        if matches!(error.raw_os_error(), Some(32 | 33)) {
            Self::InUse
        } else {
            Self::Retry(error.to_string())
        }
    }
}

type Outcome = Result<(), Failure>;

/// Para onde vai o conteúdo de um envio.
enum Target<'a> {
    New {
        parent_id: &'a str,
        name: &'a str,
    },
    Replace {
        item_id: &'a str,
        if_match: Option<&'a str>,
    },
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or_default()
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or_default()
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_owned()
    } else {
        format!("{dir}/{name}")
    }
}

/// `path` está dentro de `dir` (ou é ele), sem diferença de maiúsculas.
fn is_within(path: &str, dir: &str) -> bool {
    let (path, dir) = (key(path), key(dir));
    path == dir || path.starts_with(&format!("{dir}/"))
}

/// O placeholder de um item da nuvem.
fn entry_for(account_id: &str, item: &DriveItem) -> Entry {
    let modified = item
        .last_modified_date_time
        .as_deref()
        .and_then(parse_rfc3339);
    Entry {
        name: item.name.clone(),
        is_folder: item.is_folder(),
        size: if item.is_folder() { 0 } else { item.size },
        modified_unix: modified,
        blob: if item.is_folder() {
            FOLDER_BLOB.to_vec()
        } else {
            encode_blob(account_id, &item.id, modified)
        },
    }
}

fn folder_entry(name: &str) -> Entry {
    Entry {
        name: name.to_owned(),
        is_folder: true,
        size: 0,
        modified_unix: None,
        blob: FOLDER_BLOB.to_vec(),
    }
}

/// O que falta subir, olhando o disco: arquivos comuns (criados no computador) e placeholders
/// alterados no computador, fora os ignorados.
pub fn local_changes(fs: &dyn crate::local::LocalFs, ignore: &IgnoreList) -> Vec<String> {
    let mut found = Vec::new();
    let mut pending = vec![String::new()];
    while let Some(dir) = pending.pop() {
        let Ok(items) = fs.scan(&dir) else {
            continue;
        };
        for item in items {
            let path = join(&dir, &item.name);
            if ignore.is_ignored(&path) {
                continue;
            }
            if item.is_folder {
                pending.push(path);
                continue;
            }
            match &item.placeholder {
                None => found.push(path),
                Some(state) if !state.in_sync => found.push(path),
                Some(_) => {}
            }
        }
    }
    found.sort();
    found
}

/// Placeholder com a mesma data com que foi criado a partir da nuvem: o conteúdo não mudou no
/// computador, mesmo que o Windows tenha tirado a marca de sincronizado (renomear faz isso).
fn untouched(local: &LocalItem) -> bool {
    local
        .placeholder
        .as_ref()
        .and_then(|state| decode_blob_full(&state.blob))
        .and_then(|(_, _, base)| base)
        .is_some_and(|base| local.modified_unix == Some(base))
}

/// A linha do estado sincronizado para um item recém-confirmado na nuvem.
fn synced_row(path: &str, account_id: &str, item: &DriveItem, local: &LocalItem) -> SyncedFile {
    SyncedFile {
        path: path.to_owned(),
        account_id: account_id.to_owned(),
        item_id: item.id.clone(),
        size: local.size,
        local_mtime: local.modified_unix,
        cloud_mtime: item
            .last_modified_date_time
            .as_deref()
            .and_then(parse_rfc3339),
        ctag: item.c_tag.clone(),
        quick_xor: item
            .hashes()
            .and_then(|hashes| hashes.quick_xor_hash.clone()),
    }
}

/// Data e tamanho do arquivo iguais aos da última sincronização. Com a linha do registro, compara
/// com ela; sem, com a data com que o placeholder veio da nuvem ([`untouched`]).
fn same_metadata(local: &LocalItem, row: Option<&SyncedFile>) -> bool {
    match row {
        Some(row) => row.size == local.size && row.local_mtime == local.modified_unix,
        None => untouched(local),
    }
}

/// A nuvem mudou o conteúdo desde a última sincronização? Com a linha do registro, pela versão do
/// conteúdo (`cTag`, que não muda ao renomear); sem ela, pela data guardada no placeholder.
fn cloud_changed(row: Option<&SyncedFile>, cloud: &DriveItem, base: Option<i64>) -> bool {
    let cloud_modified = cloud
        .last_modified_date_time
        .as_deref()
        .and_then(parse_rfc3339);
    match row {
        Some(row) => match (&row.ctag, &cloud.c_tag) {
            (Some(before), Some(now)) => before != now,
            _ => cloud_modified != row.cloud_mtime,
        },
        None => base.is_some() && cloud_modified != base,
    }
}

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

impl WriteService {
    pub fn new(
        index: Arc<Index>,
        config: Arc<ConfigStore>,
        accounts: Arc<AccountService>,
        activity: Arc<ActivityLog>,
        observer: Arc<dyn SyncObserver>,
    ) -> Self {
        Self {
            index,
            config,
            accounts,
            activity,
            observer,
            state: Mutex::new(State::default()),
            wake: Condvar::new(),
        }
    }

    /// Liga a escrita para a pasta conectada e começa a atender a fila.
    ///
    /// Antes de voltar, religa o que um registro desfeito deixou comum e transforma em renomear
    /// os movimentos feitos com o app fechado: isso precisa acontecer antes da passada que aplica
    /// as mudanças da nuvem, senão ela apaga do disco o arquivo movido (o índice não o espera
    /// ali) e o movimento se perde. Bloqueia; chame fora das threads do runtime.
    pub fn start(self: &Arc<Self>, handle: Arc<MountHandle>, runtime: Handle) {
        let running = Running { handle, runtime };
        let generation = {
            let mut state = self.state.lock().expect("lock");
            state.generation += 1;
            state.running = Some(running.clone());
            state.generation
        };
        match self.index.prune_synced() {
            Ok(0) => {}
            Ok(pruned) => tracing::debug!(linhas = pruned, "registro de sincronizados limpo"),
            Err(error) => {
                tracing::warn!(%error, "não foi possível limpar o registro de sincronizados")
            }
        }
        self.reclaim_folders(&running);
        self.adopt_unseen_moves(&running);
        let service = self.clone();
        let _ = std::thread::Builder::new()
            .name("acervo-operacoes".into())
            .spawn(move || {
                service.initial_scan(generation);
                service.run(generation, Lane::Ops);
            });
        for worker in 0..UPLOAD_WORKERS {
            let service = self.clone();
            let _ = std::thread::Builder::new()
                .name(format!("acervo-envio-{worker}"))
                .spawn(move || service.run(generation, Lane::Files));
        }
        self.publish();
    }

    pub fn stop(&self) {
        {
            let mut state = self.state.lock().expect("lock");
            state.running = None;
            state.generation += 1;
        }
        self.wake.notify_all();
        self.publish();
    }

    fn running(&self, generation: u64) -> Option<Running> {
        let state = self.state.lock().expect("lock");
        (state.generation == generation)
            .then(|| state.running.clone())
            .flatten()
    }

    fn ignore_list(&self) -> IgnoreList {
        IgnoreList::new(&self.config.get().ignore_patterns())
    }

    // ---- Avisos do Windows ----

    /// Algo mudou no disco. Só anota: quem decide é a thread da escrita, depois de o arquivo
    /// ficar quieto.
    pub fn note_changed(&self, path: &str) {
        if path.is_empty() {
            return;
        }
        {
            let mut state = self.state.lock().expect("lock");
            if state.running.is_none() {
                return;
            }
            state
                .dirty
                .insert(key(path), (path.to_owned(), Instant::now() + SETTLE));
        }
        self.wake.notify_all();
    }

    /// Um programa quer apagar um placeholder: anota para apagar na nuvem e deixa o Windows
    /// apagar.
    pub fn request_delete(
        &self,
        path: &str,
        is_folder: bool,
        blob: &[u8],
    ) -> Result<(), BackendError> {
        if self.state.lock().expect("lock").running.is_none() {
            return Err(BackendError::Refused(
                "o Acervo não está pronto para gravar".into(),
            ));
        }
        let identity = decode_blob(blob);
        self.index
            .push_op(&NewWriteOp {
                kind: WriteOpKind::Delete,
                path,
                target: None,
                is_folder,
                account_id: identity.as_ref().map(|(account, _)| account.as_str()),
                item_id: identity.as_ref().map(|(_, item)| item.as_str()),
                at: now_unix(),
            })
            .map_err(|error| BackendError::Other(error.to_string()))?;
        tracing::info!(
            caminho = path,
            pasta = is_folder,
            "exclusão anotada para a nuvem"
        );
        self.wake.notify_all();
        self.publish();
        Ok(())
    }

    /// Um programa quer renomear ou mover um placeholder.
    pub fn request_rename(
        &self,
        from: &str,
        to: &RenameTarget,
        is_folder: bool,
        blob: &[u8],
    ) -> Result<(), BackendError> {
        let target = match to {
            // O Explorer apaga levando para a Lixeira.
            RenameTarget::RecycleBin => return self.request_delete(from, is_folder, blob),
            RenameTarget::Outside => {
                return Err(BackendError::Refused(
                    "para tirar algo do Acervo, copie e depois apague".into(),
                ));
            }
            RenameTarget::Inside(target) => target.as_str(),
        };
        if self.state.lock().expect("lock").running.is_none() {
            return Err(BackendError::Refused(
                "o Acervo não está pronto para gravar".into(),
            ));
        }
        if self.ignore_list().is_ignored(target) && !self.ignore_list().is_ignored(from) {
            return Err(BackendError::Refused(
                "esse nome está na lista de ignorados (fica só no computador)".into(),
            ));
        }
        // Outro item da nuvem já tem esse caminho (o Windows só vê o que já foi aberto).
        if key(target) != key(from) {
            let taken = self
                .index
                .items_at(target)
                .map_err(|error| BackendError::Other(error.to_string()))?;
            if !taken.is_empty() {
                return Err(BackendError::Refused(format!(
                    "já existe {target} no acervo"
                )));
            }
        }
        let identity = decode_blob(blob);
        self.index
            .push_op(&NewWriteOp {
                kind: WriteOpKind::Rename,
                path: from,
                target: Some(target),
                is_folder,
                account_id: identity.as_ref().map(|(account, _)| account.as_str()),
                item_id: identity.as_ref().map(|(_, item)| item.as_str()),
                at: now_unix(),
            })
            .map_err(|error| BackendError::Other(error.to_string()))?;
        tracing::info!(de = from, para = target, "renomear anotado para a nuvem");
        self.wake.notify_all();
        self.publish();
        Ok(())
    }

    /// O item está saindo (exclusão ou renomear ainda não feitos na nuvem): a listagem da pasta
    /// não pode devolvê-lo ao Windows, senão ele volta com o nome antigo antes de a nuvem mudar.
    pub fn hides(&self, path: &str) -> bool {
        let Ok(ops) = self.index.ops() else {
            return false;
        };
        ops.iter().any(|op| is_within(path, &op.path))
    }

    /// O caminho é (ou está dentro do) destino de um renomear que ainda não chegou à nuvem: a
    /// passada que aplica as mudanças da nuvem não pode apagá-lo.
    pub fn protects(&self, path: &str) -> bool {
        let Ok(ops) = self.index.ops() else {
            return false;
        };
        ops.iter()
            .filter_map(|op| op.target.as_deref())
            .any(|target| is_within(path, target))
    }

    // ---- Estado para a interface ----

    /// Pausa ou retoma o envio para a nuvem. Leituras continuam normais.
    pub fn set_paused(&self, paused: bool) {
        self.state.lock().expect("lock").paused = paused;
        self.wake.notify_all();
    }

    pub fn status(&self) -> WriteStatus {
        let ops = self.index.ops().unwrap_or_default();
        let state = self.state.lock().expect("lock");
        let held = ops
            .iter()
            .filter(|op| op.held)
            .map(|op| {
                let (files, bytes) = self.delete_size(op);
                HeldDelete {
                    id: op.id,
                    path: op.path.clone(),
                    is_folder: op.is_folder,
                    files,
                    bytes,
                }
            })
            .collect();
        WriteStatus {
            active: state.running.is_some(),
            pending: (state.dirty.len() + ops.iter().filter(|op| !op.held).count()) as u64,
            current: state
                .current_op
                .clone()
                .or_else(|| state.uploading.first().map(|(path, _)| path.clone())),
            held,
            problems: state.problems.iter().cloned().collect(),
        }
    }

    fn publish(&self) {
        self.observer.write_changed(&self.status());
    }

    /// "Apagar na nuvem": libera as exclusões que esperavam confirmação.
    pub fn confirm_deletes(&self) -> crate::error::Result<()> {
        let held: Vec<i64> = self
            .index
            .ops()?
            .into_iter()
            .filter(|op| op.held)
            .map(|op| op.id)
            .collect();
        self.index.hold_ops(&held, false)?;
        tracing::info!(exclusoes = held.len(), "exclusões confirmadas");
        self.wake.notify_all();
        self.publish();
        Ok(())
    }

    /// "Restaurar": esquece as exclusões e faz os itens voltarem para a pasta.
    pub fn restore_deletes(&self) -> crate::error::Result<()> {
        let held: Vec<WriteOp> = self.index.ops()?.into_iter().filter(|op| op.held).collect();
        let handle = self
            .state
            .lock()
            .expect("lock")
            .running
            .as_ref()
            .map(|running| running.handle.clone());
        for op in &held {
            self.index.finish_op(op.id)?;
            if let Some(handle) = &handle {
                let (parent, _) = split_path(&op.path);
                handle.refresh_dir(parent);
            }
        }
        tracing::info!(
            exclusoes = held.len(),
            "exclusões desfeitas; os itens voltam"
        );
        self.publish();
        Ok(())
    }

    fn problem(&self, path: &str, message: String) {
        tracing::warn!(caminho = path, erro = %message, "não foi para a nuvem");
        {
            let mut state = self.state.lock().expect("lock");
            state
                .problems
                .retain(|problem| key(&problem.path) != key(path));
            state.problems.push_front(WriteProblem {
                path: path.to_owned(),
                message,
                at: now_ms(),
            });
            state.problems.truncate(PROBLEMS);
        }
        self.publish();
    }

    fn solved(&self, path: &str) {
        let mut state = self.state.lock().expect("lock");
        state
            .problems
            .retain(|problem| key(&problem.path) != key(path));
    }

    // ---- A thread ----

    /// Ao abrir: arquivos comuns (ainda não enviados) e placeholders alterados no computador.
    fn initial_scan(&self, generation: u64) {
        let Some(running) = self.running(generation) else {
            return;
        };
        let found = local_changes(running.handle.as_ref(), &self.ignore_list());
        if !found.is_empty() {
            tracing::info!(
                arquivos = found.len(),
                "arquivos para enviar encontrados ao abrir"
            );
        }
        {
            let mut state = self.state.lock().expect("lock");
            let now = Instant::now();
            for path in found {
                state.dirty.entry(key(&path)).or_insert((path, now));
            }
        }
        self.publish();
    }

    fn run(&self, generation: u64, lane: Lane) {
        loop {
            let Some(running) = self.running(generation) else {
                return;
            };
            let paused = self.state.lock().expect("lock").paused;
            let worked = !paused
                && match lane {
                    Lane::Ops => self.tick_ops(&running),
                    Lane::Files => self.tick_files(&running),
                };
            if worked {
                continue;
            }
            let notify = {
                let mut state = self.state.lock().expect("lock");
                std::mem::take(&mut state.library_dirty)
            };
            if notify {
                self.observer.library_changed();
            }
            let state = self.state.lock().expect("lock");
            if state.generation != generation {
                return;
            }
            let _ = self.wake.wait_timeout(state, Duration::from_secs(1));
        }
    }

    /// Envia um arquivo da fila. Devolve se havia algo pronto.
    ///
    /// Um caminho que outra thread está enviando, ou que está dentro de um renomear/apagar
    /// pendente, espera: a operação decide o destino dele primeiro.
    fn tick_files(&self, running: &Running) -> bool {
        let pending_ops: Vec<String> = self
            .index
            .ops()
            .unwrap_or_default()
            .into_iter()
            .flat_map(|op| std::iter::once(op.path).chain(op.target))
            .collect();
        let candidates: Vec<(String, String, Instant)> = {
            let state = self.state.lock().expect("lock");
            let now = Instant::now();
            state
                .dirty
                .iter()
                .filter(|(_, (_, not_before))| *not_before <= now)
                .filter(|(_, (path, _))| {
                    !state
                        .uploading
                        .iter()
                        .any(|(busy, _)| key(busy) == key(path))
                        && !pending_ops.iter().any(|op| is_within(path, op))
                })
                .map(|(key, (path, not_before))| (key.clone(), path.clone(), *not_before))
                .collect()
        };
        if candidates.is_empty() {
            return false;
        }
        // O tamanho vem do disco, fora da trava.
        let ready: Vec<Ready> = candidates
            .into_iter()
            .map(|(key, path, not_before)| {
                let big = running
                    .handle
                    .inspect(&path)
                    .ok()
                    .flatten()
                    .is_some_and(|item| !item.is_folder && item.size > SMALL_MAX);
                Ready {
                    key,
                    path,
                    not_before,
                    big,
                }
            })
            .collect();
        let next = {
            let mut state = self.state.lock().expect("lock");
            let big_running = state.uploading.iter().filter(|(_, big)| *big).count();
            let ready: Vec<&Ready> = ready
                .iter()
                .filter(|ready| {
                    state.dirty.contains_key(&ready.key)
                        && !state
                            .uploading
                            .iter()
                            .any(|(busy, _)| key(busy) == ready.key)
                })
                .collect();
            let chosen = pick_upload(&ready, big_running).map(|index| ready[index]);
            chosen.and_then(|chosen| {
                state.dirty.remove(&chosen.key)?;
                state.uploading.push((chosen.path.clone(), chosen.big));
                Some(chosen.path.clone())
            })
        };
        let Some(path) = next else {
            return false;
        };
        self.publish();
        let result = self.sync_path(running, &path);
        self.state
            .lock()
            .expect("lock")
            .uploading
            .retain(|(busy, _)| busy != &path);
        match result {
            Ok(()) => self.solved(&path),
            Err(Failure::InUse) => self.retry_path(&path, BUSY_WAIT),
            Err(Failure::Retry(message)) => {
                self.problem(&path, message);
                self.retry_path(&path, Duration::from_secs(RETRY_SECS as u64 * 2));
            }
            Err(Failure::Permanent(message) | Failure::Conflict(message)) => {
                self.problem(&path, message)
            }
        }
        self.publish();
        true
    }

    fn retry_path(&self, path: &str, after: Duration) {
        let mut state = self.state.lock().expect("lock");
        state
            .dirty
            .entry(key(path))
            .or_insert((path.to_owned(), Instant::now() + after));
    }

    fn block_on<T>(&self, running: &Running, future: impl std::future::Future<Output = T>) -> T {
        running.runtime.block_on(future)
    }

    async fn token(&self, account_id: &str) -> Result<String, Failure> {
        Ok(self.accounts.access_token(account_id).await?)
    }

    // ---- Arquivos novos e alterados ----

    fn sync_path(&self, running: &Running, path: &str) -> Outcome {
        if self.ignore_list().is_ignored(path) {
            return Ok(());
        }
        let Some(item) = running.handle.inspect(path)? else {
            return Ok(());
        };
        if item.is_folder {
            if item.placeholder.is_none() {
                // Pasta criada no computador: o que tiver dentro sobe (a pasta é criada na nuvem
                // junto com o primeiro arquivo).
                if let Ok(children) = running.handle.scan(path) {
                    let mut state = self.state.lock().expect("lock");
                    let now = Instant::now();
                    for child in children {
                        let child_path = join(path, &child.name);
                        state
                            .dirty
                            .entry(key(&child_path))
                            .or_insert((child_path, now));
                    }
                }
            }
            return Ok(());
        }
        match &item.placeholder {
            None if self.reclaim_file(running, path, &item)? => Ok(()),
            None => self.upload_new(running, path, &item),
            Some(state) if !state.in_sync => self.upload_changed(running, path, &item),
            Some(_) => Ok(()),
        }
    }

    /// Depois de um registro desfeito (desinstalar, `acervo-cli unmount`), as pastas e os
    /// arquivos baixados viram comuns. Pastas que o índice conhece voltam a ser placeholders,
    /// de cima para baixo, junto com os arquivos baixados de cada uma. Só no fim o Windows volta
    /// a pedir o conteúdo delas: antes, os itens da nuvem esbarrariam nos arquivos comuns.
    fn reclaim_folders(&self, running: &Running) {
        let mut pending = vec![String::new()];
        let mut reclaimed = Vec::new();
        let mut files = 0;
        while let Some(dir) = pending.pop() {
            let Ok(children) = running.handle.scan(&dir) else {
                continue;
            };
            let dir_reclaimed = reclaimed.contains(&dir);
            for child in children {
                let path = join(&dir, &child.name);
                if !child.is_folder {
                    // Arquivos das pastas religadas agora (os outros passam pela fila).
                    if dir_reclaimed
                        && child.placeholder.is_none()
                        && !self.ignore_list().is_ignored(&path)
                        && matches!(self.reclaim_file(running, &path, &child), Ok(true))
                    {
                        files += 1;
                    }
                    continue;
                }
                if child.placeholder.is_some() {
                    pending.push(path);
                    continue;
                }
                let known = self
                    .index
                    .items_at(&path)
                    .is_ok_and(|items| items.iter().any(|item| item.is_folder));
                if !known {
                    continue;
                }
                match running.handle.convert(&path, &folder_entry(&child.name)) {
                    Ok(()) => {
                        reclaimed.push(path.clone());
                        pending.push(path);
                    }
                    Err(error) => {
                        tracing::warn!(caminho = %path, %error, "pasta não voltou a ser do Acervo")
                    }
                }
            }
        }
        if reclaimed.is_empty() {
            return;
        }
        for path in &reclaimed {
            running.handle.refresh_dir(path);
        }
        running.handle.refresh_dir("");
        tracing::info!(
            pastas = reclaimed.len(),
            arquivos = files,
            "pastas religadas ao Acervo"
        );
    }

    /// Placeholders de arquivo fora do caminho que o índice conhece para o item deles: foram
    /// movidos ou renomeados sem o Windows avisar (com o app fechado ou desconectado). Cada um
    /// vira um renomear na nuvem, e as exclusões pendentes do mesmo item caem. Sem isso, apagar
    /// o "duplicado" que volta no lugar antigo apagaria o item da nuvem do arquivo movido.
    fn adopt_unseen_moves(&self, running: &Running) {
        let ignore = self.ignore_list();
        let mut pending = vec![String::new()];
        let mut adopted = 0;
        while let Some(dir) = pending.pop() {
            let Ok(children) = running.handle.scan(&dir) else {
                continue;
            };
            for child in children {
                let path = join(&dir, &child.name);
                if ignore.is_ignored(&path) {
                    continue;
                }
                if child.is_folder {
                    pending.push(path);
                    continue;
                }
                match self.adopt_move(running, &path, &child) {
                    Ok(true) => adopted += 1,
                    Ok(false) => {}
                    Err(error) => {
                        tracing::warn!(caminho = %path, erro = %error.message(), "movimento não anotado")
                    }
                }
            }
        }
        if adopted > 0 {
            tracing::info!(
                arquivos = adopted,
                "movimentos sem aviso do Windows anotados para a nuvem"
            );
            self.wake.notify_all();
            self.publish();
        }
    }

    /// Um placeholder cujo item o índice conhece em outro caminho: anota o renomear na nuvem
    /// (do caminho do índice para este), tira o duplicado que o Windows tenha recriado no lugar
    /// antigo e descarta as exclusões do mesmo item. Devolve se era um movimento.
    fn adopt_move(
        &self,
        running: &Running,
        path: &str,
        local: &LocalItem,
    ) -> Result<bool, Failure> {
        let Some(state) = &local.placeholder else {
            return Ok(false);
        };
        let Some((account_id, item_id, _)) = decode_blob_full(&state.blob) else {
            return Ok(false);
        };
        let Some(known) = self
            .index
            .item(&account_id, &item_id)
            .map_err(Failure::from)?
        else {
            return Ok(false);
        };
        if known.is_folder || key(&known.path) == key(path) {
            return Ok(false);
        }
        let ops = self.index.ops().map_err(Failure::from)?;
        let same_item = |op: &WriteOp| {
            op.account_id.as_deref() == Some(account_id.as_str())
                && op.item_id.as_deref() == Some(item_id.as_str())
        };
        if ops.iter().any(|op| {
            op.kind == WriteOpKind::Rename
                && (same_item(op)
                    || op
                        .target
                        .as_deref()
                        .is_some_and(|target| key(target) == key(path)))
        }) {
            // Já anotado (pelo aviso do Windows ou numa passada anterior).
            return Ok(false);
        }
        // Outro item da nuvem já ocupa o caminho novo: não dá para mover para lá.
        let taken = self.index.items_at(path).map_err(Failure::from)?;
        if !taken.is_empty() {
            tracing::warn!(de = %known.path, para = path, "movimento sem aviso para um nome já usado; ignorado");
            return Ok(false);
        }
        // O lugar antigo: vazio, ou o mesmo item recriado pelo Windows a partir do índice.
        if let Some(old) = running.handle.inspect(&known.path)? {
            let duplicate = old.placeholder.as_ref().is_some_and(|old_state| {
                old_state.in_sync
                    && decode_blob(&old_state.blob).as_ref()
                        == Some(&(account_id.clone(), item_id.clone()))
            });
            if !duplicate {
                tracing::warn!(de = %known.path, para = path, "o lugar antigo tem outro arquivo; movimento ignorado");
                return Ok(false);
            }
            crate::local::LocalFs::remove(running.handle.as_ref(), &known.path)?;
        }
        for op in ops.iter().filter(|op| {
            op.kind == WriteOpKind::Delete
                && (same_item(op)
                    || (op.item_id.is_none() && !op.is_folder && key(&op.path) == key(&known.path)))
        }) {
            self.index.finish_op(op.id).map_err(Failure::from)?;
        }
        self.index
            .push_op(&NewWriteOp {
                kind: WriteOpKind::Rename,
                path: &known.path,
                target: Some(path),
                is_folder: false,
                account_id: Some(&account_id),
                item_id: Some(&item_id),
                at: now_unix(),
            })
            .map_err(Failure::from)?;
        tracing::info!(de = %known.path, para = path, "movido sem aviso do Windows; anotado para a nuvem");
        Ok(true)
    }

    /// Arquivo comum igual ao item da nuvem no mesmo caminho (mesmo tamanho e mesma data, como
    /// fica um arquivo baixado pelo app): volta a ser placeholder sincronizado, sem enviar nada.
    fn reclaim_file(
        &self,
        running: &Running,
        path: &str,
        local: &LocalItem,
    ) -> Result<bool, Failure> {
        let items = self.index.items_at(path).map_err(Failure::from)?;
        let mut files = items.into_iter().filter(|item| !item.is_folder);
        let (Some(item), None) = (files.next(), files.next()) else {
            return Ok(false);
        };
        let modified = item.modified_at.as_deref().and_then(parse_rfc3339);
        let row = self
            .index
            .synced(path)
            .map_err(Failure::from)?
            .filter(|row| row.account_id == item.account_id && row.item_id == item.id);
        // Arquivo comum está inteiro no disco: com hash conhecido, só o conteúdo decide. Data e
        // tamanho iguais não bastam (C1): um programa que salva trocando o arquivo inteiro deixa
        // um arquivo comum no lugar do placeholder, e pode preservar os dois.
        let expected = item
            .quick_xor
            .as_deref()
            .or(row.as_ref().and_then(|row| row.quick_xor.as_deref()));
        let same = item.size == local.size
            && match expected {
                Some(expected) => {
                    let file = running.handle.open_stable(path)?;
                    hash::same_hash(&hash::quick_xor(file)?, expected)
                }
                // Sem hash: baixado e desfeito pela desinstalação (a data é a da nuvem),
                // ou enviado e o app parou antes de converter (A3, o registro guardou).
                None => {
                    (modified.is_some() && modified == local.modified_unix)
                        || row.as_ref().is_some_and(|row| {
                            row.size == local.size && row.local_mtime == local.modified_unix
                        })
                }
            };
        if !same {
            // O mesmo item, sincronizado, que só mudou no computador: um programa salvou
            // trocando o arquivo inteiro. Volta a ser placeholder "alterado" e sobe como alteração
            // do item, sem cópia "(conflito PC)".
            let cloud_unchanged = row.as_ref().is_some_and(|row| {
                match (row.quick_xor.as_deref(), item.quick_xor.as_deref()) {
                    (Some(before), Some(now)) => hash::same_hash(before, now),
                    _ => modified.is_some() && modified == row.cloud_mtime,
                }
            });
            if !cloud_unchanged {
                return Ok(false);
            }
            running
                .handle
                .adopt(path, &encode_blob(&item.account_id, &item.id, modified))?;
            tracing::info!(
                caminho = path,
                "arquivo trocado por inteiro no computador; sobe como alteração"
            );
            self.retry_path(path, Duration::ZERO);
            return Ok(true);
        }
        let entry = Entry {
            name: item.name.clone(),
            is_folder: false,
            size: item.size,
            modified_unix: modified,
            blob: encode_blob(&item.account_id, &item.id, modified),
        };
        running
            .handle
            .convert(path, &entry)
            .map_err(Failure::from)?;
        self.remember(
            running,
            SyncedFile {
                path: path.to_owned(),
                account_id: item.account_id.clone(),
                item_id: item.id.clone(),
                size: item.size,
                local_mtime: None,
                cloud_mtime: modified,
                ctag: None,
                quick_xor: item.quick_xor.clone(),
            },
        )?;
        tracing::info!(
            caminho = path,
            "arquivo do computador religado ao item da nuvem"
        );
        Ok(true)
    }

    /// A linha do registro para o placeholder em `path`, se ainda vale: do mesmo item e do mesmo
    /// placeholder (a data da nuvem no blob é a da linha; a passada da nuvem troca as duas).
    fn synced_for(&self, path: &str, local: &LocalItem) -> Result<Option<SyncedFile>, Failure> {
        let Some((account_id, item_id, base)) = local
            .placeholder
            .as_ref()
            .and_then(|state| decode_blob_full(&state.blob))
        else {
            return Ok(None);
        };
        Ok(self
            .index
            .synced(path)
            .map_err(Failure::from)?
            .filter(|row| {
                row.account_id == account_id && row.item_id == item_id && row.cloud_mtime == base
            }))
    }

    /// Placeholder que o Windows deu como alterado: o conteúdo ainda é o da última sincronização?
    /// Data e tamanho iguais não bastam (C1: há programas que gravam e preservam os dois). Com o
    /// arquivo inteiro no disco, compara o hash com `expected` (o da nuvem) ou o do registro.
    fn same_as_synced(
        &self,
        running: &Running,
        path: &str,
        local: &LocalItem,
        expected: Option<&str>,
    ) -> Result<bool, Failure> {
        let Some(state) = local.placeholder.as_ref() else {
            return Ok(false);
        };
        let row = self.synced_for(path, local)?;
        if !same_metadata(local, row.as_ref()) {
            return Ok(false);
        }
        if state.on_disk < local.size {
            // Nem tudo está no disco: nenhum programa gravou (gravar baixa o arquivo inteiro).
            return Ok(true);
        }
        let Some(expected) = expected.or(row.as_ref().and_then(|row| row.quick_xor.as_deref()))
        else {
            tracing::info!(
                caminho = path,
                "sem hash da nuvem para conferir; o arquivo sobe de novo"
            );
            return Ok(false);
        };
        let file = running.handle.open_local_only(path)?;
        match hash::quick_xor(file) {
            Ok(actual) if hash::same_hash(&actual, expected) => Ok(true),
            Ok(_) => {
                tracing::info!(
                    caminho = path,
                    "conteúdo mudou com a mesma data e tamanho; o arquivo sobe"
                );
                Ok(false)
            }
            Err(error) => {
                // Um trecho não estava no disco (o Windows disse que estava): não foi alterado.
                tracing::debug!(caminho = path, %error, "arquivo não está inteiro no disco");
                Ok(true)
            }
        }
    }

    /// Grava no registro que `row.path` está igual nos dois lados, com a data e o tamanho que o
    /// arquivo tem agora no disco (converter e marcar como sincronizado mudam a data).
    fn remember(&self, running: &Running, mut row: SyncedFile) -> Result<(), Failure> {
        if let Some(now) = running.handle.inspect(&row.path)? {
            row.size = now.size;
            row.local_mtime = now.modified_unix;
        }
        self.index
            .record_synced(&row, now_unix())
            .map_err(Failure::from)
    }

    /// Espaço livre de uma conta (guardado por um minuto).
    fn remaining(&self, running: &Running, account_id: &str) -> Result<u64, Failure> {
        if let Some((remaining, at)) = self.state.lock().expect("lock").quotas.get(account_id)
            && at.elapsed() < QUOTA_TTL
        {
            return Ok(*remaining);
        }
        let remaining = self.block_on(running, async {
            let token = self.token(account_id).await?;
            let drive = self.accounts.graph().drive(&token).await?;
            Ok::<_, Failure>(drive.quota.map_or(u64::MAX, |quota| quota.remaining))
        })?;
        self.state
            .lock()
            .expect("lock")
            .quotas
            .insert(account_id.to_owned(), (remaining, Instant::now()));
        Ok(remaining)
    }

    fn spend(&self, account_id: &str, bytes: u64) {
        if let Some((remaining, _)) = self.state.lock().expect("lock").quotas.get_mut(account_id) {
            *remaining = remaining.saturating_sub(bytes);
        }
    }

    /// Para qual conta vai um arquivo novo nesta pasta.
    fn place(&self, running: &Running, dir: &str, size: u64) -> Result<String, Failure> {
        let parts: Vec<&str> = dir.split('/').filter(|part| !part.is_empty()).collect();
        let mut candidates = Vec::new();
        let mut last_error = None;
        for record in self.config.get().accounts {
            if self
                .index
                .base_item_id(&record.id)
                .map_err(Failure::from)?
                .is_none()
            {
                continue;
            }
            let mut depth = 0;
            for len in (1..=parts.len()).rev() {
                let prefix = parts[..len].join("/");
                if self
                    .index
                    .folder_id(&record.id, &prefix)
                    .map_err(Failure::from)?
                    .is_some()
                {
                    depth = len;
                    break;
                }
            }
            match self.remaining(running, &record.id) {
                Ok(remaining) => candidates.push(Candidate {
                    account_id: record.id,
                    depth,
                    remaining,
                }),
                Err(error) => last_error = Some(error),
            }
        }
        if candidates.is_empty()
            && let Some(error) = last_error
        {
            return Err(error);
        }
        choose_account(&candidates, size, RESERVE_BYTES)
            .map(|candidate| candidate.account_id.clone())
            .map_err(|error| Failure::Permanent(error.to_string()))
    }

    /// Garante a pasta `dir` na conta, criando o que faltar, e devolve o ID dela. As pastas
    /// criadas no computador viram placeholders.
    fn ensure_folders(
        &self,
        running: &Running,
        account_id: &str,
        dir: &str,
    ) -> Result<String, Failure> {
        let mut current = self
            .index
            .base_item_id(account_id)
            .map_err(Failure::from)?
            .ok_or_else(|| Failure::Retry("a conta ainda não sincronizou".into()))?;
        let mut path = String::new();
        let mut cloud_path = String::new();
        for part in dir.split('/').filter(|part| !part.is_empty()) {
            path = join(&path, part);
            match self
                .index
                .folder_id(account_id, &path)
                .map_err(Failure::from)?
            {
                Some(id) => {
                    current = id;
                    cloud_path = join(&cloud_path, part);
                }
                None => {
                    let item = self.block_on(running, async {
                        let token = self.token(account_id).await?;
                        Ok::<_, Failure>(
                            self.accounts
                                .graph()
                                .create_folder(&token, &current, part)
                                .await?,
                        )
                    })?;
                    cloud_path = join(&cloud_path, &item.name);
                    self.index
                        .place(account_id, &item, &cloud_path)
                        .map_err(Failure::from)?;
                    tracing::info!(pasta = %path, conta = account_id, "pasta criada na nuvem");
                    current = item.id;
                }
            }
            // Pasta criada no computador: passa a ser do Acervo.
            if let Ok(Some(local)) = running.handle.inspect(&path)
                && local.placeholder.is_none()
                && let Err(error) = running.handle.convert(&path, &folder_entry(part))
            {
                tracing::debug!(pasta = %path, %error, "pasta continua comum");
            }
        }
        Ok(current)
    }

    fn upload_new(&self, running: &Running, path: &str, local: &LocalItem) -> Outcome {
        let (dir, name) = split_path(path);
        let account_id = self.place(running, dir, local.size)?;
        let parent_id = self.ensure_folders(running, &account_id, dir)?;
        tracing::info!(caminho = path, conta = %account_id, bytes = local.size, "enviando arquivo novo");
        let result = self.send(
            running,
            path,
            local,
            &account_id,
            Target::New {
                parent_id: &parent_id,
                name,
            },
        );
        let item = match result {
            Err(Failure::Conflict(_)) => {
                // Já existe na nuvem um item com esse nome que o índice ainda não conhece.
                return self.upload_conflict(running, path, local, &account_id, &parent_id);
            }
            other => other?,
        };
        self.finish_upload(running, path, local, &account_id, &item, false)
    }

    fn upload_changed(&self, running: &Running, path: &str, local: &LocalItem) -> Outcome {
        if self.adopt_move(running, path, local)? {
            return Ok(());
        }
        let state = local.placeholder.as_ref().expect("placeholder");
        let Some((account_id, item_id, base)) = decode_blob_full(&state.blob) else {
            return Ok(());
        };
        let row = self.synced_for(path, local)?;
        if state.on_disk < local.size && !same_metadata(local, row.as_ref()) {
            // Um programa que grava o arquivo baixa tudo antes; parcial aqui não é alteração.
            tracing::debug!(
                caminho = path,
                "placeholder fora de sincronia sem conteúdo completo"
            );
            return Ok(());
        }
        let cloud = self.block_on(running, async {
            let token = self.token(&account_id).await?;
            match self.accounts.graph().item(&token, &item_id).await {
                Ok(item) => Ok(Some(item)),
                Err(GraphError::NotFound(_)) => Ok(None),
                Err(error) => Err(Failure::from(error)),
            }
        })?;
        let (dir, name) = split_path(path);
        let Some(cloud) = cloud else {
            // Apagado na nuvem enquanto era alterado aqui: sobe como arquivo novo.
            let parent_id = self.ensure_folders(running, &account_id, dir)?;
            let item = self.send(
                running,
                path,
                local,
                &account_id,
                Target::New {
                    parent_id: &parent_id,
                    name,
                },
            )?;
            return self.finish_upload(running, path, local, &account_id, &item, true);
        };
        let changed_in_cloud = cloud_changed(row.as_ref(), &cloud, base);
        let cloud_hash = cloud
            .hashes()
            .and_then(|hashes| hashes.quick_xor_hash.as_deref());
        if !changed_in_cloud
            && cloud.size == local.size
            && self.same_as_synced(running, path, local, cloud_hash)?
        {
            // O Windows tira a marca de sincronizado ao renomear, sem o conteúdo mudar.
            running
                .handle
                .mark_synced(path, &entry_for(&account_id, &cloud))?;
            self.remember(running, synced_row(path, &account_id, &cloud, local))?;
            return Ok(());
        }
        if changed_in_cloud {
            // Mudou nos dois lados: a versão do computador sobe com outro nome.
            let parent_id = match cloud.parent_id() {
                Some(parent) => parent.to_owned(),
                None => self.ensure_folders(running, &account_id, dir)?,
            };
            return self.upload_conflict(running, path, local, &account_id, &parent_id);
        }
        tracing::info!(caminho = path, conta = %account_id, bytes = local.size, "enviando alteração");
        let result = self.send(
            running,
            path,
            local,
            &account_id,
            Target::Replace {
                item_id: &item_id,
                if_match: cloud.e_tag.as_deref(),
            },
        );
        let item = match result {
            Err(Failure::Conflict(_)) => {
                // A nuvem mudou entre a leitura e o envio: olha de novo daqui a pouco.
                self.retry_path(path, SETTLE);
                return Ok(());
            }
            other => other?,
        };
        self.finish_upload(running, path, local, &account_id, &item, true)
    }

    /// Depois do envio: o índice já conhece o item e o arquivo vira placeholder sincronizado.
    /// Se o arquivo mudou durante o envio, fica para subir de novo.
    fn finish_upload(
        &self,
        running: &Running,
        path: &str,
        before: &LocalItem,
        account_id: &str,
        item: &DriveItem,
        was_placeholder: bool,
    ) -> Outcome {
        let (dir, _) = split_path(path);
        let cloud_path = join(&self.cloud_dir(account_id, dir), &item.name);
        self.index
            .place(account_id, item, &cloud_path)
            .map_err(Failure::from)?;
        self.spend(account_id, item.size);
        self.state.lock().expect("lock").library_dirty = true;
        // Antes de converter: se o app parar aqui, a próxima abertura religa o arquivo ao item
        // em vez de enviar de novo como "(conflito PC)" (A3).
        let row = synced_row(path, account_id, item, before);
        self.index
            .record_synced(&row, now_unix())
            .map_err(Failure::from)?;
        let entry = entry_for(account_id, item);
        let now = running.handle.inspect(path)?;
        let unchanged = now.as_ref().is_some_and(|now| {
            now.size == before.size && now.modified_unix == before.modified_unix
        });
        if !unchanged {
            tracing::info!(caminho = path, "mudou durante o envio; sobe de novo");
            if !was_placeholder {
                running.handle.adopt(path, &entry.blob)?;
            }
            self.retry_path(path, SETTLE);
            return Ok(());
        }
        if was_placeholder {
            running.handle.mark_synced(path, &entry)?;
        } else {
            running.handle.convert(path, &entry)?;
        }
        self.remember(running, row)?;
        tracing::info!(
            caminho = path,
            conta = account_id,
            bytes = item.size,
            "arquivo na nuvem"
        );
        Ok(())
    }

    /// O caminho da pasta na conta, com os nomes como estão na nuvem.
    fn cloud_dir(&self, account_id: &str, dir: &str) -> String {
        if dir.is_empty() {
            return String::new();
        }
        self.index
            .items_at(dir)
            .ok()
            .and_then(|items| {
                items
                    .into_iter()
                    .find(|item| item.account_id == account_id && item.is_folder)
            })
            .map_or_else(|| dir.to_owned(), |item| item.path)
    }

    /// Já existe na nuvem outra versão com esse nome: a do computador sobe como
    /// "nome (conflito PC)" e o arquivo local passa a ter esse nome. A versão da nuvem volta a
    /// aparecer com o nome original.
    fn upload_conflict(
        &self,
        running: &Running,
        path: &str,
        local: &LocalItem,
        account_id: &str,
        parent_id: &str,
    ) -> Outcome {
        let (dir, name) = split_path(path);
        let conflict = conflict_name(name);
        let conflict_path = join(dir, &conflict);
        if running.handle.inspect(&conflict_path)?.is_some() {
            return Err(Failure::Permanent(format!(
                "conflito: a nuvem tem outra versão e {conflict_path} já existe"
            )));
        }
        let item = self.send(
            running,
            path,
            local,
            account_id,
            Target::New {
                parent_id,
                name: &conflict,
            },
        )?;
        running.handle.rename_local(path, &conflict_path)?;
        let was_placeholder = local.placeholder.is_some();
        let renamed = LocalItem {
            name: conflict.clone(),
            ..local.clone()
        };
        self.finish_upload(
            running,
            &conflict_path,
            &renamed,
            account_id,
            &item,
            was_placeholder,
        )?;
        running.handle.refresh_dir(dir);
        self.problem(
            path,
            format!("a nuvem tinha outra versão; a do computador foi salva como {conflict}"),
        );
        Ok(())
    }

    /// Envia o conteúdo do arquivo: numa chamada só até 4 MB, senão em blocos, continuando uma
    /// sessão guardada se o arquivo for o mesmo.
    fn send(
        &self,
        running: &Running,
        path: &str,
        local: &LocalItem,
        account_id: &str,
        target: Target<'_>,
    ) -> Result<DriveItem, Failure> {
        let mut file = running.handle.open_stable(path)?;
        let size = file.metadata()?.len();
        // A nuvem guarda a data do arquivo no computador, e não a do envio (M7).
        let modified = local.modified_unix.map(format_rfc3339);
        let transfer = self.activity.start(NewTransfer {
            direction: TransferDirection::Upload,
            path,
            account_id,
            process: None,
            range: 0..size,
            file_size: size,
        });
        let result = if size <= SIMPLE_UPLOAD_MAX {
            let mut content = Vec::with_capacity(size as usize);
            file.read_to_end(&mut content)
                .map_err(Failure::from)
                .and_then(|_| {
                    self.block_on(running, async {
                        let token = self.token(account_id).await?;
                        let graph = self.accounts.graph();
                        let item = match target {
                            Target::New { parent_id, name } => {
                                graph.upload_new(&token, parent_id, name, content).await?
                            }
                            Target::Replace { item_id, if_match } => {
                                graph
                                    .upload_replace(&token, item_id, content, if_match)
                                    .await?
                            }
                        };
                        let Some(modified) = modified.as_deref() else {
                            return Ok(item);
                        };
                        match graph.set_modified(&token, &item.id, modified).await {
                            Ok(updated) => Ok::<_, Failure>(updated),
                            Err(error) => {
                                // O conteúdo já subiu; sem a data, a nuvem mostra a do envio.
                                tracing::warn!(caminho = path, %error, "não foi possível gravar a data na nuvem");
                                Ok(item)
                            }
                        }
                    })
                })
                .inspect(|_| self.activity.progress(transfer, size))
        } else {
            self.send_chunks(
                running,
                path,
                local,
                account_id,
                &target,
                &mut file,
                size,
                transfer,
                modified.as_deref(),
            )
        };
        self.activity
            .finish(transfer, result.as_ref().err().map(Failure::message));
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn send_chunks(
        &self,
        running: &Running,
        path: &str,
        local: &LocalItem,
        account_id: &str,
        target: &Target<'_>,
        file: &mut std::fs::File,
        size: u64,
        transfer: crate::activity::TransferId,
        modified: Option<&str>,
    ) -> Result<DriveItem, Failure> {
        let graph = self.accounts.graph();
        // Uma sessão guardada só serve para o mesmo arquivo, do mesmo tamanho e data.
        let saved = self
            .index
            .saved_upload(path)
            .map_err(Failure::from)?
            .filter(|saved| {
                saved.size == size
                    && saved.modified == local.modified_unix
                    && saved.account_id == account_id
                    && match target {
                        Target::New { parent_id, name } => {
                            saved.parent_id.as_deref() == Some(*parent_id)
                                && saved.name.as_deref() == Some(*name)
                        }
                        Target::Replace { item_id, .. } => {
                            saved.item_id.as_deref() == Some(*item_id)
                        }
                    }
            });
        for attempt in 0..2 {
            let resumed = match (&saved, attempt) {
                (Some(saved), 0) => self
                    .block_on(running, graph.upload_status(&saved.upload_url))
                    .ok()
                    .map(|session| (saved.upload_url.clone(), session.next_offset().unwrap_or(0))),
                _ => None,
            };
            let (upload_url, mut offset) = match resumed {
                Some(resumed) => {
                    tracing::info!(caminho = path, de = resumed.1, "continuando envio");
                    resumed
                }
                None => {
                    let session = self.block_on(running, async {
                        let token = self.token(account_id).await?;
                        let session = match target {
                            Target::New { parent_id, name } => {
                                graph
                                    .upload_session_new(&token, parent_id, name, modified)
                                    .await?
                            }
                            Target::Replace { item_id, if_match } => {
                                graph
                                    .upload_session_replace(&token, item_id, *if_match, modified)
                                    .await?
                            }
                        };
                        Ok::<_, Failure>(session)
                    })?;
                    let (item_id, parent_id, name) = match target {
                        Target::New { parent_id, name } => (
                            None,
                            Some((*parent_id).to_owned()),
                            Some((*name).to_owned()),
                        ),
                        Target::Replace { item_id, .. } => {
                            (Some((*item_id).to_owned()), None, None)
                        }
                    };
                    self.index
                        .save_upload(
                            path,
                            &SavedUpload {
                                upload_url: session.upload_url.clone(),
                                size,
                                modified: local.modified_unix,
                                account_id: account_id.to_owned(),
                                item_id,
                                parent_id,
                                name,
                            },
                        )
                        .map_err(Failure::from)?;
                    (session.upload_url, 0)
                }
            };
            let mut buffer = vec![0u8; CHUNK];
            loop {
                file.seek(SeekFrom::Start(offset))?;
                let want = CHUNK.min((size - offset) as usize);
                file.read_exact(&mut buffer[..want])?;
                let result = self.block_on(
                    running,
                    graph.upload_chunk(&upload_url, offset, size, buffer[..want].to_vec()),
                );
                match result {
                    Ok(UploadProgress::Next(next)) => {
                        offset = next;
                        self.activity.progress(transfer, offset);
                    }
                    Ok(UploadProgress::Done(item)) => {
                        let _ = self.index.forget_upload(path);
                        self.activity.progress(transfer, size);
                        return Ok(*item);
                    }
                    Err(GraphError::UploadExpired) if attempt == 0 => {
                        let _ = self.index.forget_upload(path);
                        break;
                    }
                    Err(error) => {
                        if matches!(error, GraphError::Conflict(_)) {
                            let _ = self.index.forget_upload(path);
                            self.block_on(running, graph.cancel_upload(&upload_url));
                        }
                        return Err(error.into());
                    }
                }
            }
        }
        Err(Failure::Retry(
            "a sessão de upload venceu duas vezes".into(),
        ))
    }

    // ---- Renomear e apagar ----

    /// Atende a próxima operação guardada que estiver pronta. Devolve se havia alguma.
    fn tick_ops(&self, running: &Running) -> bool {
        let Ok(mut ops) = self.index.ops() else {
            return false;
        };
        // Exclusões novas: antes de apagar algo na nuvem, confere se o item não foi só movido
        // sem aviso (o arquivo continua no disco em outro lugar).
        let deletes_now: Vec<i64> = ops
            .iter()
            .filter(|op| op.kind == WriteOpKind::Delete)
            .map(|op| op.id)
            .collect();
        let scan = {
            let mut state = self.state.lock().expect("lock");
            let changed =
                !deletes_now.is_empty() && state.move_scan_for.as_ref() != Some(&deletes_now);
            if changed {
                state.move_scan_for = Some(deletes_now);
            }
            changed
        };
        if scan {
            self.adopt_unseen_moves(running);
            ops = match self.index.ops() {
                Ok(ops) => ops,
                Err(_) => return false,
            };
            let ids = ops
                .iter()
                .filter(|op| op.kind == WriteOpKind::Delete)
                .map(|op| op.id)
                .collect();
            self.state.lock().expect("lock").move_scan_for = Some(ids);
        }
        let renames_pending = ops.iter().any(|op| op.kind == WriteOpKind::Rename);
        let now = now_unix();
        let ready: Vec<&WriteOp> = ops
            .iter()
            .filter(|op| !op.held && op.next_try_at <= now && op.created_at + OP_SETTLE_SECS <= now)
            .collect();
        if ready.is_empty() {
            return false;
        }
        // Trava de exclusão em massa: o que ainda não foi confirmado é somado junto.
        let confirmed = self.index.confirmed_ops().unwrap_or_default();
        let deletes: Vec<&WriteOp> = ops
            .iter()
            .filter(|op| op.kind == WriteOpKind::Delete && !op.held && !confirmed.contains(&op.id))
            .collect();
        if !deletes.is_empty() {
            let paths: Vec<String> = deletes.iter().map(|op| op.path.clone()).collect();
            let (mut files, mut bytes) = (0, 0);
            for index in top_level_deletes(&paths) {
                let (f, b) = self.delete_size(deletes[index]);
                files += f;
                bytes += b;
            }
            if needs_confirmation(files, bytes) {
                let ids: Vec<i64> = deletes.iter().map(|op| op.id).collect();
                let _ = self.index.hold_ops(&ids, true);
                tracing::warn!(
                    arquivos = files,
                    bytes,
                    "exclusão em massa: esperando confirmação na tela Início"
                );
                self.publish();
                return true;
            }
        }
        // Renomear antes de apagar; exclusões da pasta mais de fora para a mais de dentro. Uma
        // operação que envolve um arquivo subindo agora espera o envio terminar.
        let uploading: Vec<String> = self
            .state
            .lock()
            .expect("lock")
            .uploading
            .iter()
            .map(|(path, _)| path.clone())
            .collect();
        let Some(op) = ready
            .iter()
            // Apagar só depois de todo renomear pendente: um item movido para fora de uma pasta
            // apagada precisa sair dela na nuvem antes.
            .filter(|op| op.kind == WriteOpKind::Rename || !renames_pending)
            .filter(|op| {
                !uploading.iter().any(|busy| {
                    is_within(busy, &op.path)
                        || op
                            .target
                            .as_deref()
                            .is_some_and(|target| is_within(busy, target))
                })
            })
            .min_by_key(|op| {
                (
                    op.kind == WriteOpKind::Delete,
                    op.path.matches('/').count(),
                    op.id,
                )
            })
            .copied()
        else {
            return false;
        };
        let label = op.target.clone().unwrap_or_else(|| op.path.clone());
        self.state.lock().expect("lock").current_op = Some(label.clone());
        self.publish();
        let result = match op.kind {
            WriteOpKind::Rename => self.apply_rename(running, op),
            WriteOpKind::Delete => self.apply_delete(running, op),
        };
        self.state.lock().expect("lock").current_op = None;
        match result {
            Ok(()) => {
                let _ = self.index.finish_op(op.id);
                if op.kind == WriteOpKind::Delete && op.is_folder {
                    // O que estava dentro já foi junto com a pasta.
                    for inner in ops.iter().filter(|other| {
                        other.id != op.id
                            && other.kind == WriteOpKind::Delete
                            && is_within(&other.path, &op.path)
                    }) {
                        let _ = self.index.finish_op(inner.id);
                    }
                }
                self.solved(&label);
            }
            // A nuvem já tem esse nome: o PC ficou com o nome novo e a nuvem com o antigo. A
            // operação fica (o nome antigo continua escondido no PC) e tenta de novo; renomear de
            // novo no PC resolve, porque a operação seguinte move o mesmo item.
            Err(Failure::Conflict(message)) if op.kind == WriteOpKind::Rename => {
                let wait = (RETRY_SECS << op.attempts.min(7)).min(RETRY_MAX_SECS);
                let message = format!("{message}; renomeie de novo no computador");
                let _ = self.index.retry_op(op.id, &message, now_unix() + wait);
                self.problem(&label, message);
            }
            Err(Failure::Permanent(message) | Failure::Conflict(message)) => {
                let _ = self.index.finish_op(op.id);
                self.problem(&label, message);
            }
            Err(failure) => {
                let wait = (RETRY_SECS << op.attempts.min(7)).min(RETRY_MAX_SECS);
                let message = failure.message();
                let _ = self.index.retry_op(op.id, &message, now_unix() + wait);
                if !matches!(failure, Failure::InUse) {
                    self.problem(&label, message);
                }
            }
        }
        self.publish();
        true
    }

    /// Quantos arquivos e bytes uma exclusão tira da nuvem.
    fn delete_size(&self, op: &WriteOp) -> (u64, u64) {
        if let (Some(account), Some(item)) = (&op.account_id, &op.item_id) {
            return match self.index.item(account, item) {
                Ok(Some(found)) => (1, found.size),
                _ => (1, 0),
            };
        }
        self.index
            .items_at(&op.path)
            .unwrap_or_default()
            .iter()
            .filter(|item| item.is_folder == op.is_folder)
            .map(|item| {
                self.index
                    .subtree_size(&item.account_id, &item.id)
                    .unwrap_or((1, item.size))
            })
            .fold((0, 0), |(files, bytes), (f, b)| (files + f, bytes + b))
    }

    /// Os itens da nuvem atingidos por uma operação: o do placeholder (arquivo) ou os de todas as
    /// contas com esse caminho (pasta).
    fn op_items(&self, op: &WriteOp) -> Vec<(String, String)> {
        if let (Some(account), Some(item)) = (&op.account_id, &op.item_id) {
            return vec![(account.clone(), item.clone())];
        }
        self.index
            .items_at(&op.path)
            .unwrap_or_default()
            .into_iter()
            .filter(|item| item.is_folder == op.is_folder)
            .map(|item| (item.account_id, item.id))
            .collect()
    }

    fn apply_rename(&self, running: &Running, op: &WriteOp) -> Outcome {
        let target = op.target.as_deref().unwrap_or_default();
        // O Windows aprovou, mas o renomear pode ter falhado ou sido desfeito.
        let Some(local) = running.handle.inspect(target)? else {
            tracing::info!(de = %op.path, para = target, "renomear não aconteceu no disco; ignorado");
            return Ok(());
        };
        if key(target) != key(&op.path) && running.handle.inspect(&op.path)?.is_some() {
            tracing::info!(de = %op.path, para = target, "o item continua no lugar; ignorado");
            return Ok(());
        }
        let (from_dir, from_name) = split_path(&op.path);
        let (to_dir, to_name) = split_path(target);
        let moved = key(from_dir) != key(to_dir);
        let items = self.op_items(op);
        if items.is_empty() {
            // Item que a nuvem não tem (ainda não tinha subido): sobe com o nome novo.
            self.note_changed(target);
            return Ok(());
        }
        for (account_id, item_id) in &items {
            let new_parent = if moved {
                Some(self.ensure_folders(running, account_id, to_dir)?)
            } else {
                None
            };
            let new_name = (from_name != to_name).then_some(to_name);
            let item = self.block_on(running, async {
                let token = self.token(account_id).await?;
                Ok::<_, Failure>(
                    self.accounts
                        .graph()
                        .move_item(&token, item_id, new_name, new_parent.as_deref())
                        .await?,
                )
            })?;
            if op.is_folder {
                // Nome e pai novos da pasta; os caminhos de tudo dentro dela saem disso.
                self.index
                    .apply(account_id, std::slice::from_ref(&item))
                    .map_err(Failure::from)?;
                self.index
                    .rebuild_account_paths(account_id)
                    .map_err(Failure::from)?;
                self.index
                    .move_synced(&op.path, target)
                    .map_err(Failure::from)?;
            } else {
                let cloud_path = join(&self.cloud_dir(account_id, to_dir), &item.name);
                self.index
                    .place(account_id, &item, &cloud_path)
                    .map_err(Failure::from)?;
                self.index
                    .move_synced(&op.path, target)
                    .map_err(Failure::from)?;
                // A nuvem pode ter mudado a data: o placeholder acompanha, sem liberar nada.
                // Renomear tira a marca de sincronizado; o conteúdo é conferido antes de voltar.
                let synced = local
                    .placeholder
                    .as_ref()
                    .is_some_and(|state| state.in_sync);
                let cloud_hash = item
                    .hashes()
                    .and_then(|hashes| hashes.quick_xor_hash.as_deref());
                if local.size == item.size
                    && (synced || self.same_as_synced(running, target, &local, cloud_hash)?)
                {
                    running
                        .handle
                        .mark_synced(target, &entry_for(account_id, &item))?;
                    self.remember(running, synced_row(target, account_id, &item, &local))?;
                }
            }
        }
        self.state.lock().expect("lock").library_dirty = true;
        tracing::info!(de = %op.path, para = target, "renomeado na nuvem");
        Ok(())
    }

    fn apply_delete(&self, running: &Running, op: &WriteOp) -> Outcome {
        if running.handle.inspect(&op.path)?.is_some() {
            // Exclusão desfeita (ou o item voltou): nada a fazer.
            tracing::info!(caminho = %op.path, "o item continua no disco; exclusão ignorada");
            return Ok(());
        }
        let mut deleted = 0;
        for (account_id, item_id) in self.op_items(op) {
            // Item que o índice não conhece mais: já saiu do Acervo na nuvem (apagado ou movido
            // para fora pelo site). Apagar pelo ID mexeria em algo fora do Acervo.
            if self
                .index
                .item(&account_id, &item_id)
                .map_err(Failure::from)?
                .is_none()
            {
                tracing::info!(caminho = %op.path, "o item não está mais no acervo; nada a apagar");
                continue;
            }
            self.block_on(running, async {
                let token = self.token(&account_id).await?;
                Ok::<_, Failure>(self.accounts.graph().delete_item(&token, &item_id).await?)
            })?;
            self.index
                .forget_item(&account_id, &item_id)
                .map_err(Failure::from)?;
            deleted += 1;
        }
        self.index.forget_synced(&op.path).map_err(Failure::from)?;
        if deleted > 0 {
            self.state.lock().expect("lock").library_dirty = true;
            tracing::info!(caminho = %op.path, "apagado na nuvem (vai para a lixeira do OneDrive)");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mount::{Pin, PlaceholderState};

    struct Disk(HashMap<String, Vec<LocalItem>>);

    impl crate::local::LocalFs for Disk {
        fn scan(&self, dir: &str) -> Result<Vec<LocalItem>, MountError> {
            Ok(self.0.get(dir).cloned().unwrap_or_default())
        }
        fn remove(&self, _path: &str) -> Result<(), MountError> {
            unreachable!()
        }
        fn replace(&self, _path: &str, _entry: &Entry) -> Result<(), MountError> {
            unreachable!()
        }
        fn dehydrate(&self, _path: &str) -> Result<u64, MountError> {
            unreachable!()
        }
    }

    fn local(name: &str, folder: bool, placeholder: Option<bool>) -> LocalItem {
        LocalItem {
            name: name.into(),
            is_folder: folder,
            size: 1,
            modified_unix: None,
            accessed_unix: None,
            placeholder: placeholder.map(|in_sync| PlaceholderState {
                blob: Vec::new(),
                on_disk: 1,
                pin: Pin::Unspecified,
                in_sync,
            }),
        }
    }

    #[test]
    fn finds_new_and_changed_files_but_not_ignored_ones() {
        let disk = Disk(HashMap::from([
            (
                String::new(),
                vec![local("Jogos", true, Some(true)), local("nova", true, None)],
            ),
            (
                "Jogos".into(),
                vec![
                    local("rom.zip", false, Some(true)),
                    local("rom.srm", false, None),
                    local("jogo.nsp", false, None),
                    local("editado.txt", false, Some(false)),
                ],
            ),
            ("nova".into(), vec![local("a.txt", false, None)]),
        ]));
        let ignore = IgnoreList::new(crate::write_rules::DEFAULT_IGNORE);
        assert_eq!(
            local_changes(&disk, &ignore),
            ["Jogos/editado.txt", "Jogos/rom.srm", "nova/a.txt"]
        );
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
        assert!(is_within("jogos/gb", "Jogos/GB"));
        assert!(!is_within("jogos/gba/a.zip", "jogos/gb"));
    }

    #[test]
    fn graph_errors_become_retry_or_permanent() {
        assert!(matches!(
            Failure::from(GraphError::InsufficientStorage),
            Failure::Permanent(_)
        ));
        assert!(matches!(
            Failure::from(GraphError::Conflict("x".into())),
            Failure::Conflict(_)
        ));
        assert!(matches!(
            Failure::from(GraphError::Throttled),
            Failure::Retry(_)
        ));
        assert!(matches!(
            Failure::from(GraphError::Api {
                status: 500,
                code: String::new(),
                message: String::new()
            }),
            Failure::Retry(_)
        ));
    }

    fn cloud_item(modified: &str, ctag: Option<&str>) -> DriveItem {
        serde_json::from_value(serde_json::json!({
            "id": "i1", "name": "a.srm", "size": 8, "file": {},
            "lastModifiedDateTime": modified, "cTag": ctag,
        }))
        .unwrap()
    }

    fn row(ctag: Option<&str>, cloud_mtime: i64) -> SyncedFile {
        SyncedFile {
            path: "a.srm".into(),
            account_id: "A".into(),
            item_id: "i1".into(),
            size: 8,
            local_mtime: Some(500),
            cloud_mtime: Some(cloud_mtime),
            ctag: ctag.map(str::to_owned),
            quick_xor: None,
        }
    }

    #[test]
    fn cloud_change_uses_the_content_tag_when_there_is_one() {
        let t0 = "2026-12-29T10:00:00Z";
        let t0_unix = parse_rfc3339(t0).unwrap();
        let later = "2026-12-29T11:00:00Z";
        // Renomeado na nuvem: a data muda, a versão do conteúdo não.
        assert!(!cloud_changed(
            Some(&row(Some("c1"), t0_unix)),
            &cloud_item(later, Some("c1")),
            Some(t0_unix)
        ));
        assert!(cloud_changed(
            Some(&row(Some("c1"), t0_unix)),
            &cloud_item(t0, Some("c2")),
            Some(t0_unix)
        ));
        // Sem cTag dos dois lados: a data da linha.
        assert!(cloud_changed(
            Some(&row(None, t0_unix)),
            &cloud_item(later, Some("c1")),
            Some(t0_unix)
        ));
        // Sem linha: como antes, a data do placeholder.
        assert!(!cloud_changed(None, &cloud_item(t0, None), Some(t0_unix)));
        assert!(cloud_changed(None, &cloud_item(later, None), Some(t0_unix)));
        assert!(!cloud_changed(None, &cloud_item(later, None), None));
    }

    #[test]
    fn same_metadata_prefers_the_recorded_state() {
        let mut item = local("a.srm", false, Some(false));
        item.size = 8;
        item.modified_unix = Some(500);
        assert!(same_metadata(&item, Some(&row(None, 1))));
        item.modified_unix = Some(501);
        assert!(!same_metadata(&item, Some(&row(None, 1))));
        item.modified_unix = Some(500);
        item.size = 9;
        assert!(!same_metadata(&item, Some(&row(None, 1))));
    }

    #[test]
    fn small_files_go_first_and_big_ones_never_take_every_thread() {
        let now = Instant::now();
        let file = |name: &str, age: u64, big: bool| Ready {
            key: name.into(),
            path: name.into(),
            not_before: now - Duration::from_secs(age),
            big,
        };
        let jogo = file("jogo.nsp", 60, true);
        let outro = file("outro.zip", 30, true);
        let save = file("save.srm", 1, false);

        // O save chegou por último, mas é pequeno: passa na frente.
        assert_eq!(pick_upload(&[&jogo, &outro, &save], 0), Some(2));
        // Sem pequenos, o grande mais antigo, enquanto houver vaga para grandes.
        assert_eq!(pick_upload(&[&jogo, &outro], 1), Some(0));
        // Com os grandes no limite, a thread livre fica para os pequenos.
        assert_eq!(pick_upload(&[&jogo, &outro], MAX_BIG_UPLOADS), None);
        assert_eq!(pick_upload(&[&jogo, &save], MAX_BIG_UPLOADS), Some(1));
    }
}
