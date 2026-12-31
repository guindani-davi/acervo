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
//! Renomear e apagar têm uma thread própria; arquivos sobem em outras três. Sem internet, nada se
//! perde: os avisos de arquivo são refeitos ao abrir (a pasta é percorrida) e renomear/apagar
//! ficam no índice.
//!
//! O que fazer em cada caso está em [`crate::plan`], sem rede nem disco; aqui ficam a fila, as
//! threads e o estado para a interface. Os outros módulos executam as decisões: [`files`]
//! (arquivos novos e alterados), [`ops`] (renomear, apagar e movimentos sem aviso) e [`upload`]
//! (o envio, a escolha da conta e as pastas na nuvem).

mod failure;
mod files;
mod ops;
mod upload;

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use graph::DriveItem;
use mount::{BackendError, Entry, LocalItem, MountHandle, RenameTarget};
use tokio::runtime::Handle;

use crate::accounts::AccountService;
use crate::activity::ActivityLog;
use crate::config::ConfigStore;
use crate::dto::{HeldDelete, WriteProblem, WriteStatus};
use crate::index::{Index, NewWriteOp, SyncedFile, WriteOp, WriteOpKind, key};
use crate::mount_backend::{FOLDER_BLOB, account_gate, decode_blob, encode_blob, parse_rfc3339};
use crate::plan::{ACCOUNT_WAIT_SECS, AccountGate, RETRY_SECS, is_within};
use crate::sync::SyncObserver;
use crate::write_rules::{IgnoreList, split_path};

use failure::Failure;

/// Quanto tempo um arquivo precisa ficar sem mudança antes de subir.
const SETTLE: Duration = Duration::from_secs(5);

/// Quanto tempo renomear/apagar esperam antes de conferir o disco, em segundos.
const OP_SETTLE_SECS: i64 = 3;

/// Arquivo em uso: tenta de novo depois disto.
const BUSY_WAIT: Duration = Duration::from_secs(10);

/// Arquivos subindo ao mesmo tempo. Renomear e apagar têm uma thread só para eles e não esperam
/// os envios.
const UPLOAD_WORKERS: usize = 3;

/// No máximo tantos arquivos grandes sobem juntos: sempre sobra uma vaga para os pequenos (um
/// `.srm` novo não espera horas atrás de um jogo de vários GB).
const MAX_BIG_UPLOADS: usize = 2;

/// Até este tamanho o arquivo é "pequeno" e passa na frente.
const SMALL_MAX: u64 = 64 << 20;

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

    /// Quais contas estão prontas: as outras não têm nada enviado, movido nem apagado (A7).
    fn gate(&self) -> AccountGate {
        account_gate(&self.config, &self.index)
    }

    /// Falha com [`Failure::Waiting`] se alguma das contas não está pronta.
    fn require_ready<'a>(
        &self,
        accounts: impl IntoIterator<Item = &'a str>,
    ) -> Result<(), Failure> {
        let gate = self.gate();
        match accounts.into_iter().find(|account| !gate.ready(account)) {
            Some(account) => Err(Failure::waiting(account)),
            None => Ok(()),
        }
    }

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

    /// Ao abrir: arquivos comuns (ainda não enviados) e placeholders alterados no computador.
    fn initial_scan(&self, generation: u64) {
        let Some(running) = self.running(generation) else {
            return;
        };
        let found = local_changes(running.handle.as_ref(), &self.ignore_list());
        if !found.is_empty() {
            // Nem todos sobem: placeholder fora de sincronia com o conteúdo igual só é religado.
            let first: Vec<&str> = found.iter().take(10).map(String::as_str).collect();
            tracing::info!(
                arquivos = found.len(),
                primeiros = %first.join(" | "),
                "arquivos para conferir encontrados ao abrir"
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
            Err(Failure::Waiting(message)) => {
                tracing::debug!(caminho = %path, motivo = %message, "envio espera a conta");
                self.retry_path(&path, Duration::from_secs(ACCOUNT_WAIT_SECS as u64));
            }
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use mount::{MountError, Pin, PlaceholderState};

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
