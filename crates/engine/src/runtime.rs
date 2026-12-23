//! Monta os serviços do núcleo juntos (configuração, contas, índice, sincronização e leitura do
//! acervo), para o app e a CLI usarem a mesma montagem.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::accounts::AccountService;
use crate::activity::ActivityLog;
use crate::config::{ConfigFile, ConfigStore};
use crate::dto::{AccountRef, ActivitySnapshot, MountStatus, Settings};
use crate::error::Result;
use crate::index::Index;
use crate::library::Library;
use crate::mount_backend::LibraryBackend;
use crate::paths::AppPaths;
use crate::sync::{SyncObserver, SyncService};

#[derive(Clone)]
pub struct Engine {
    pub config: Arc<ConfigStore>,
    pub accounts: Arc<AccountService>,
    pub index: Arc<Index>,
    pub library: Arc<Library>,
    pub sync: Arc<SyncService>,
    pub activity: Arc<ActivityLog>,
    observer: Arc<dyn SyncObserver>,
    default_mount_dir: PathBuf,
    mount: Arc<Mutex<MountState>>,
}

struct MountState {
    status: MountStatus,
    handle: Option<mount::MountHandle>,
}

/// Repassa os avisos e, quando o índice muda, faz o Windows pedir de novo o conteúdo das pastas
/// já abertas (senão os itens novos não aparecem nelas).
struct RefreshMount {
    inner: Arc<dyn SyncObserver>,
    mount: Arc<Mutex<MountState>>,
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
        let mount = self.mount.clone();
        let running = self.running.clone();
        // Percorre as pastas no disco: fora das threads do runtime.
        std::thread::spawn(move || {
            if let Some(handle) = &mount.lock().expect("lock").handle {
                let refreshed = handle.refresh();
                tracing::debug!(pastas = refreshed, "pastas do Explorer reativadas");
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
}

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
        let mount = Arc::new(Mutex::new(MountState {
            status: MountStatus::Off,
            handle: None,
        }));
        // Toda mudança no índice também reativa as pastas já abertas no Explorer.
        let observer: Arc<dyn SyncObserver> = Arc::new(RefreshMount {
            inner: observer,
            mount: mount.clone(),
            running: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        });
        Self {
            activity: Arc::new(ActivityLog::new(observer.clone())),
            mount,
            default_mount_dir,
            library: Arc::new(Library::new(index.clone(), config.clone())),
            sync: Arc::new(SyncService::new(
                accounts.clone(),
                config.clone(),
                index.clone(),
                observer.clone(),
            )),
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

    pub fn mount_status(&self) -> MountStatus {
        self.mount.lock().expect("lock").status.clone()
    }

    /// Registra e conecta a pasta do Acervo no Explorer. Bloqueia enquanto registra; chame fora
    /// das threads do runtime. `runtime` atende os downloads pedidos pelo Windows.
    pub fn start_mount(&self, runtime: tokio::runtime::Handle, icon: String) {
        let path = self.mount_path();
        let backend = Arc::new(LibraryBackend::new(
            self.index.clone(),
            self.config.clone(),
            self.accounts.clone(),
            self.activity.clone(),
            runtime,
        ));
        let options = mount::MountOptions {
            path: path.clone(),
            display_name: "Acervo".into(),
            icon,
            version: env!("CARGO_PKG_VERSION").into(),
        };
        let path_text = path.display().to_string();
        let (status, handle) = match mount::mount(&options, backend) {
            Ok(handle) => {
                tracing::info!(pasta = %path_text, "pasta do Acervo conectada");
                (MountStatus::Active { path: path_text }, Some(handle))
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
            state.status = status.clone();
            state.handle = handle;
        }
        self.observer.mount_changed(&status);
    }

    /// Desconecta a pasta (ao sair do app). Os placeholders continuam no disco.
    pub fn stop_mount(&self) {
        // Descartar o handle desconecta (no Windows).
        let _handle = self.mount.lock().expect("lock").handle.take();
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
        Settings {
            sync_interval_minutes: self.config.get().sync_interval_minutes(),
        }
    }

    /// Grava as preferências; o novo intervalo vale a partir da próxima espera.
    pub fn save_settings(&self, settings: &Settings) -> Result<Settings> {
        self.config.update(|config| {
            config.sync_interval_minutes = Some(settings.sync_interval_minutes.clamp(1, 24 * 60));
            Ok(())
        })?;
        self.sync.request_sync();
        Ok(self.settings())
    }
}
