//! Monta os serviços do núcleo juntos (configuração, contas, índice, sincronização e leitura do
//! acervo), para o app e a CLI usarem a mesma montagem.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::accounts::AccountService;
use crate::activity::ActivityLog;
use crate::cache::CacheService;
use crate::config::{ConfigFile, ConfigStore, MAX_CACHE_LIMIT_GB};
use crate::dto::{
    AccountRef, ActivitySnapshot, CacheStatus, LibraryEntry, LocalState, MountStatus, Settings,
    WriteStatus,
};
use crate::error::{EngineError, Result};
use crate::index::{Index, key};
use crate::library::Library;
use crate::local;
use crate::mount_backend::LibraryBackend;
use crate::paths::AppPaths;
use crate::sync::{SyncObserver, SyncService};
use crate::writer::WriteService;

#[derive(Clone)]
pub struct Engine {
    pub config: Arc<ConfigStore>,
    pub accounts: Arc<AccountService>,
    pub index: Arc<Index>,
    pub library: Arc<Library>,
    pub sync: Arc<SyncService>,
    pub activity: Arc<ActivityLog>,
    pub cache: Arc<CacheService>,
    pub writer: Arc<WriteService>,
    observer: Arc<dyn SyncObserver>,
    default_mount_dir: PathBuf,
    mount: Arc<Mutex<MountState>>,
}

#[derive(Default)]
struct MountState {
    status: Option<MountStatus>,
    handle: Option<Arc<mount::MountHandle>>,
    backend: Option<Arc<LibraryBackend>>,
}

impl MountState {
    fn connected(&self) -> Option<(Arc<mount::MountHandle>, Arc<LibraryBackend>)> {
        Some((self.handle.clone()?, self.backend.clone()?))
    }
}

/// Repassa os avisos e, quando o índice muda, aplica nos placeholders o que mudou na nuvem e faz
/// o Windows pedir de novo o conteúdo das pastas já abertas (senão os itens novos não aparecem).
struct RefreshMount {
    inner: Arc<dyn SyncObserver>,
    mount: Arc<Mutex<MountState>>,
    cache: Arc<CacheService>,
    /// Uma passada por vez: os avisos chegam em rajada durante uma sincronização longa.
    running: Arc<std::sync::atomic::AtomicBool>,
}

impl SyncObserver for RefreshMount {
    fn status_changed(&self, status: &crate::dto::SyncStatus) {
        self.inner.status_changed(status);
    }

    fn library_changed(&self) {
        self.inner.library_changed();
        use std::sync::atomic::Ordering;
        if self.running.swap(true, Ordering::AcqRel) {
            return;
        }
        let connected = self.mount.lock().expect("lock").connected();
        let running = self.running.clone();
        let cache = self.cache.clone();
        // Percorre as pastas no disco: fora das threads do runtime.
        std::thread::spawn(move || {
            if let Some((handle, backend)) = connected {
                apply_cloud_changes(&handle, &backend);
                let refreshed = handle.refresh();
                tracing::debug!(pastas = refreshed, "pastas do Explorer reativadas");
                cache.poke();
            }
            running.store(false, Ordering::Release);
        });
    }

    fn activity_changed(&self) {
        self.inner.activity_changed();
    }

    fn mount_changed(&self, status: &MountStatus) {
        self.inner.mount_changed(status);
    }

    fn cache_changed(&self, status: &CacheStatus) {
        self.inner.cache_changed(status);
    }

    fn write_changed(&self, status: &WriteStatus) {
        self.inner.write_changed(status);
    }
}

/// O delta já está no índice: leva para os placeholders que existem no disco.
fn apply_cloud_changes(handle: &mount::MountHandle, backend: &LibraryBackend) {
    use mount::Backend;
    let expected = |dir: &str| backend.list(dir);
    let keep = |path: &str| backend.protects(path);
    // Conta sem o índice completo (ressincronizando, sem pasta-base) não perde nada do disco.
    let gate = backend.account_gate();
    match local::reconcile_keeping(handle, &expected, &keep, &gate) {
        Ok(report) => {
            if !report.removed.is_empty() || !report.replaced.is_empty() {
                tracing::info!(
                    apagados = report.removed.len(),
                    atualizados = report.replaced.len(),
                    "mudanças da nuvem aplicadas na pasta"
                );
            }
            for path in &report.kept {
                tracing::info!(caminho = %path, "pasta apagada na nuvem ficou por ter arquivo local");
            }
        }
        Err(error) => tracing::debug!(%error, "mudanças da nuvem ficam para depois"),
    }
}

/// Última pasta registrada no Windows, para reconhecê-la depois de um registro desfeito.
const MOUNT_PATH_KEY: &str = "mount_path";

impl Engine {
    /// Os serviços reais: configuração e índice nas pastas do sistema, tokens no cofre.
    pub fn for_system(paths: &AppPaths, observer: Arc<dyn SyncObserver>) -> Result<Self> {
        let config = Arc::new(ConfigStore::load(ConfigFile::new(paths.config_file()))?);
        let accounts = Arc::new(AccountService::for_system_with(config.clone())?);
        let index = Arc::new(Index::open(&paths.index_file())?);
        Ok(Self::assemble(
            config,
            accounts,
            index,
            observer,
            paths.default_mount_dir.clone(),
        ))
    }

    pub fn assemble(
        config: Arc<ConfigStore>,
        accounts: Arc<AccountService>,
        index: Arc<Index>,
        observer: Arc<dyn SyncObserver>,
        default_mount_dir: PathBuf,
    ) -> Self {
        let mount = Arc::new(Mutex::new(MountState::default()));
        let cache = Arc::new(CacheService::new(
            config.clone(),
            index.clone(),
            observer.clone(),
        ));
        // Toda mudança no índice também chega às pastas já abertas no Explorer.
        let observer: Arc<dyn SyncObserver> = Arc::new(RefreshMount {
            inner: observer,
            mount: mount.clone(),
            cache: cache.clone(),
            running: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        });
        let activity = Arc::new(ActivityLog::new(observer.clone()));
        let writer = Arc::new(WriteService::new(
            index.clone(),
            config.clone(),
            accounts.clone(),
            activity.clone(),
            observer.clone(),
        ));
        Self {
            activity,
            writer,
            mount,
            default_mount_dir,
            library: Arc::new(Library::new(index.clone(), config.clone())),
            sync: Arc::new(SyncService::new(
                accounts.clone(),
                config.clone(),
                index.clone(),
                observer.clone(),
            )),
            cache,
            observer,
            config,
            accounts,
            index,
        }
    }

    /// Desconecta a conta e tira o que era dela do índice.
    pub async fn remove_account(&self, account_id: &str) -> Result<()> {
        self.accounts.remove_account(account_id).await?;
        self.sync.forget_account(account_id)
    }

    /// Onde fica a pasta do Acervo.
    pub fn mount_path(&self) -> PathBuf {
        self.config
            .get()
            .mount_path
            .unwrap_or_else(|| self.default_mount_dir.clone())
    }

    /// A pasta já foi registrada pelo Acervo. Sem a marca (versões antigas), vale se tudo o que
    /// está na raiz também está no índice.
    fn was_ours(&self, path: &std::path::Path) -> bool {
        match self.index.meta(MOUNT_PATH_KEY) {
            Ok(Some(saved)) => saved.eq_ignore_ascii_case(&path.display().to_string()),
            _ => std::fs::read_dir(path).is_ok_and(|entries| {
                let names: Vec<String> = entries
                    .flatten()
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect();
                !names.is_empty()
                    && names.iter().all(|name| {
                        self.index
                            .items_at(name)
                            .is_ok_and(|items| !items.is_empty())
                    })
            }),
        }
    }

    pub fn mount_status(&self) -> MountStatus {
        self.mount
            .lock()
            .expect("lock")
            .status
            .clone()
            .unwrap_or(MountStatus::Off)
    }

    /// Registra e conecta a pasta do Acervo no Explorer. Bloqueia enquanto registra; chame fora
    /// das threads do runtime. `runtime` atende os downloads pedidos pelo Windows.
    pub fn start_mount(&self, runtime: tokio::runtime::Handle, icon: String) {
        let path = self.mount_path();
        let backend = Arc::new(
            LibraryBackend::new(
                self.index.clone(),
                self.config.clone(),
                self.accounts.clone(),
                self.activity.clone(),
                runtime.clone(),
            )
            .with_cache(self.cache.clone())
            .with_writer(self.writer.clone()),
        );
        let options = mount::MountOptions {
            path: path.clone(),
            display_name: "Acervo".into(),
            icon,
            version: env!("CARGO_PKG_VERSION").into(),
            was_ours: self.was_ours(&path),
        };
        let path_text = path.display().to_string();
        let (status, handle) = match mount::mount(&options, backend.clone()) {
            Ok(handle) => {
                tracing::info!(pasta = %path_text, "pasta do Acervo conectada");
                if let Err(error) = self.index.set_meta(MOUNT_PATH_KEY, &path_text) {
                    tracing::warn!(%error, "não guardou a pasta registrada");
                }
                (
                    MountStatus::Active { path: path_text },
                    Some(Arc::new(handle)),
                )
            }
            Err(mount::MountError::Unsupported) => (MountStatus::Unsupported, None),
            Err(error) => {
                tracing::error!(pasta = %path_text, %error, "pasta do Acervo não conectou");
                (
                    MountStatus::Error {
                        path: path_text,
                        message: error.to_string(),
                    },
                    None,
                )
            }
        };
        {
            let mut state = self.mount.lock().expect("lock");
            state.status = Some(status.clone());
            state.handle = handle.clone();
            state.backend = handle.as_ref().map(|_| backend.clone());
        }
        if let Some(handle) = handle {
            // A escrita primeiro: ela registra os movimentos feitos com o app fechado, que a
            // passada da nuvem precisa respeitar (`protects`).
            self.writer.start(handle.clone(), runtime);
            // O que mudou na nuvem enquanto o app estava fechado.
            apply_cloud_changes(&handle, &backend);
            self.cache.start(handle);
        }
        self.observer.mount_changed(&status);
    }

    /// Desconecta a pasta (ao sair do app). Os placeholders continuam no disco.
    pub fn stop_mount(&self) {
        self.cache.stop();
        self.writer.stop();
        // Descartar o handle desconecta (no Windows).
        let mut state = self.mount.lock().expect("lock");
        state.backend.take();
        let _handle = state.handle.take();
    }

    fn handle(&self) -> Result<Arc<mount::MountHandle>> {
        self.mount
            .lock()
            .expect("lock")
            .handle
            .clone()
            .ok_or(EngineError::MountInactive)
    }

    /// "Sempre manter neste dispositivo" num item do acervo (arquivo ou pasta).
    pub fn pin(&self, path: &str) -> Result<()> {
        self.handle()?.pin(path);
        Ok(())
    }

    /// "Liberar espaço" num item do acervo (arquivo ou pasta).
    pub fn free(&self, path: &str) -> Result<()> {
        self.handle()?.free(path);
        Ok(())
    }

    /// Caminho de um item do acervo no disco.
    pub fn local_path(&self, path: &str) -> PathBuf {
        path.split('/')
            .filter(|part| !part.is_empty())
            .fold(self.mount_path(), |full, part| full.join(part))
    }

    /// Preenche `local` nas entradas com o que está no computador. Sem a pasta conectada, deixa
    /// como está. Lê só atributos: não baixa nada.
    pub fn annotate(&self, entries: &mut [LibraryEntry]) {
        let Ok(handle) = self.handle() else { return };
        let mut by_dir: HashMap<String, HashMap<String, mount::LocalItem>> = HashMap::new();
        for entry in entries.iter_mut() {
            let dir = entry
                .path
                .rsplit_once('/')
                .map_or(String::new(), |(dir, _)| dir.to_owned());
            let items = by_dir.entry(key(&dir)).or_insert_with(|| {
                handle
                    .scan(&dir)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|item| (key(&item.name), item))
                    .collect()
            });
            entry.local = local_state(entry.is_folder, items.get(&key(&entry.name)));
        }
    }

    pub fn activity_snapshot(&self) -> ActivitySnapshot {
        let (active, recent, processes, total_bytes) = self.activity.snapshot();
        ActivitySnapshot {
            active,
            recent,
            processes,
            total_bytes,
            accounts: self
                .config
                .get()
                .accounts
                .into_iter()
                .map(|record| AccountRef {
                    id: record.id,
                    email: record.email,
                })
                .collect(),
        }
    }

    pub fn settings(&self) -> Settings {
        let config = self.config.get();
        Settings {
            sync_interval_minutes: config.sync_interval_minutes(),
            cache_limit_gb: config.cache_limit_gb(),
            ignore: config.ignore_patterns(),
            start_with_windows: config.start_with_windows(),
        }
    }

    /// Grava as preferências; o novo intervalo vale a partir da próxima espera, e o limite do
    /// cache na hora.
    pub fn save_settings(&self, settings: &Settings) -> Result<Settings> {
        let previous = self.config.get().cache_limit_gb();
        self.config.update(|config| {
            config.sync_interval_minutes = Some(settings.sync_interval_minutes.clamp(1, 24 * 60));
            config.cache_limit_gb = Some(settings.cache_limit_gb.clamp(1, MAX_CACHE_LIMIT_GB));
            config.ignore = Some(normalize_patterns(&settings.ignore));
            config.start_with_windows = Some(settings.start_with_windows);
            Ok(())
        })?;
        self.sync.request_sync();
        if self.config.get().cache_limit_gb() != previous {
            let cache = self.cache.clone();
            std::thread::spawn(move || cache.enforce());
        }
        Ok(self.settings())
    }
}

impl Engine {
    /// Pausa a sincronização: o índice não busca mudanças e nada sobe para a nuvem. Os arquivos
    /// continuam abrindo. Não fica gravado: abrir o app de novo retoma.
    pub fn set_paused(&self, paused: bool) {
        self.sync.set_paused(paused);
        self.writer.set_paused(paused);
        tracing::info!(paused, "sincronização pausada/retomada");
    }

    pub fn is_paused(&self) -> bool {
        self.sync.is_paused()
    }

    pub fn write_status(&self) -> WriteStatus {
        self.writer.status()
    }

    /// Confirma as exclusões em massa que esperavam na tela Início.
    pub fn confirm_deletes(&self) -> Result<()> {
        self.writer.confirm_deletes()
    }

    /// Desfaz as exclusões em massa: os itens voltam para a pasta.
    pub fn restore_deletes(&self) -> Result<()> {
        self.writer.restore_deletes()
    }
}

/// Sem espaços nas pontas, sem linhas vazias e sem repetidos.
fn normalize_patterns(patterns: &[String]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    patterns
        .iter()
        .map(|pattern| pattern.trim().to_owned())
        .filter(|pattern| !pattern.is_empty() && seen.insert(pattern.to_lowercase()))
        .collect()
}

/// O estado de um item a partir do que está no disco.
fn local_state(is_folder: bool, item: Option<&mount::LocalItem>) -> Option<LocalState> {
    let pinned = item
        .and_then(|item| item.placeholder.as_ref())
        .is_some_and(|state| state.pin == mount::Pin::Pinned);
    if is_folder {
        return pinned.then_some(LocalState::Pinned);
    }
    if pinned {
        return Some(LocalState::Pinned);
    }
    let Some(item) = item else {
        return Some(LocalState::Cloud);
    };
    Some(match &item.placeholder {
        // Arquivo comum com o mesmo nome: está no computador.
        None => LocalState::Local,
        Some(state) if state.on_disk == 0 => LocalState::Cloud,
        Some(state) if state.on_disk >= item.size => LocalState::Local,
        Some(state) => LocalState::Partial {
            bytes: state.on_disk,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mount::{LocalItem, Pin, PlaceholderState};

    fn item(size: u64, on_disk: u64, pin: Pin) -> LocalItem {
        LocalItem {
            name: "a.zip".into(),
            is_folder: false,
            size,
            modified_unix: None,
            accessed_unix: None,
            placeholder: Some(PlaceholderState {
                blob: Vec::new(),
                on_disk,
                pin,
                in_sync: true,
            }),
        }
    }

    #[test]
    fn ignore_patterns_are_cleaned() {
        let patterns = vec![
            " *.nsp ".to_owned(),
            String::new(),
            "*.NSP".to_owned(),
            "Thumbs.db".to_owned(),
        ];
        assert_eq!(normalize_patterns(&patterns), ["*.nsp", "Thumbs.db"]);
    }

    #[test]
    fn local_state_from_disk() {
        assert_eq!(local_state(false, None), Some(LocalState::Cloud));
        assert_eq!(
            local_state(false, Some(&item(10, 0, Pin::Unspecified))),
            Some(LocalState::Cloud)
        );
        assert_eq!(
            local_state(false, Some(&item(10, 4, Pin::Unspecified))),
            Some(LocalState::Partial { bytes: 4 })
        );
        assert_eq!(
            local_state(false, Some(&item(10, 10, Pin::Unspecified))),
            Some(LocalState::Local)
        );
        assert_eq!(
            local_state(false, Some(&item(10, 0, Pin::Pinned))),
            Some(LocalState::Pinned)
        );
        assert_eq!(local_state(true, None), None);
        assert_eq!(
            local_state(true, Some(&item(0, 0, Pin::Pinned))),
            Some(LocalState::Pinned)
        );
    }
}
