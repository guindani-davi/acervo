//! O limite do cache local: mede o que está no disco e, quando passa do limite, libera os
//! arquivos usados há mais tempo. Arquivos fixados não contam nem saem.

use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::config::ConfigStore;
use crate::dto::CacheStatus;
use crate::index::Index;
use crate::local::{self, LocalFs};
use crate::sync::SyncObserver;

/// Espera depois de um download antes de medir (os downloads vêm em rajada).
const SETTLE: Duration = Duration::from_secs(15);

/// Mede de tempos em tempos mesmo sem download (arquivo lido do disco, fixado pelo Explorer).
const PERIOD: Duration = Duration::from_secs(5 * 60);

pub struct CacheService {
    config: Arc<ConfigStore>,
    index: Arc<Index>,
    observer: Arc<dyn SyncObserver>,
    fs: Mutex<Option<Arc<dyn LocalFs>>>,
    status: Mutex<CacheStatus>,
    poke: Mutex<Option<mpsc::Sender<()>>>,
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

impl CacheService {
    pub fn new(
        config: Arc<ConfigStore>,
        index: Arc<Index>,
        observer: Arc<dyn SyncObserver>,
    ) -> Self {
        let status = CacheStatus {
            limit: config.get().cache_limit_bytes(),
            ..CacheStatus::default()
        };
        Self {
            config,
            index,
            observer,
            fs: Mutex::new(None),
            status: Mutex::new(status),
            poke: Mutex::new(None),
        }
    }

    pub fn status(&self) -> CacheStatus {
        let mut status = self.status.lock().expect("lock").clone();
        status.limit = self.config.get().cache_limit_bytes();
        status
    }

    /// A pasta conectou: mede agora e passa a vigiar numa thread própria.
    pub fn start(self: &Arc<Self>, fs: Arc<dyn LocalFs>) {
        *self.fs.lock().expect("lock") = Some(fs);
        let (sender, receiver) = mpsc::channel::<()>();
        *self.poke.lock().expect("lock") = Some(sender);
        let cache = Arc::downgrade(self);
        let spawned = std::thread::Builder::new()
            .name("acervo-cache".into())
            .spawn(move || {
                loop {
                    let Some(service) = cache.upgrade() else {
                        break;
                    };
                    service.enforce();
                    drop(service);
                    match receiver.recv_timeout(PERIOD) {
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Ok(()) => {
                            std::thread::sleep(SETTLE);
                            while receiver.try_recv().is_ok() {}
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                    }
                }
            });
        if let Err(error) = spawned {
            tracing::error!(%error, "não iniciou a vigilância do cache");
        }
    }

    /// A pasta desconectou: a thread termina.
    pub fn stop(&self) {
        self.poke.lock().expect("lock").take();
        self.fs.lock().expect("lock").take();
        let status = {
            let mut status = self.status.lock().expect("lock");
            status.active = false;
            status.clone()
        };
        self.observer.cache_changed(&status);
    }

    /// Pede uma medição (depois da espera de [`SETTLE`]).
    pub fn poke(&self) {
        if let Some(sender) = self.poke.lock().expect("lock").as_ref() {
            let _ = sender.send(());
        }
    }

    /// O app baixou algo de `path` agora.
    pub fn record_download(&self, path: &str) {
        if let Err(error) = self.index.touch(path, now()) {
            tracing::debug!(%error, "não registrou o uso do arquivo");
        }
        self.poke();
    }

    fn fs(&self) -> Option<Arc<dyn LocalFs>> {
        self.fs.lock().expect("lock").clone()
    }

    /// Mede, libera o que passou do limite e avisa a interface. Bloqueia enquanto percorre.
    pub fn enforce(&self) -> CacheStatus {
        let Some(fs) = self.fs() else {
            return self.status();
        };
        let limit = self.config.get().cache_limit_bytes();
        let downloads = self.index.last_downloads().unwrap_or_default();
        let mut files = local::cached_files(fs.as_ref(), &downloads);
        let chosen: Vec<String> = local::choose_evictions(&files, limit)
            .into_iter()
            .map(|file| file.path.clone())
            .collect();
        let mut freed = 0;
        for path in &chosen {
            match fs.dehydrate(path) {
                Ok(bytes) => {
                    freed += bytes;
                    files.retain(|file| &file.path != path);
                }
                Err(error) => tracing::debug!(caminho = %path, %error, "não liberou"),
            }
        }
        if freed > 0 {
            tracing::info!(
                arquivos = chosen.len(),
                bytes = freed,
                limite = limit,
                "cache passou do limite; liberados os usados há mais tempo"
            );
        }
        self.publish(&files, limit)
    }

    /// Libera tudo que não está fixado.
    pub fn free_all(&self) -> CacheStatus {
        let Some(fs) = self.fs() else {
            return self.status();
        };
        let mut files = local::cached_files(fs.as_ref(), &Default::default());
        let mut freed = 0;
        files.retain(|file| {
            if file.pinned {
                return true;
            }
            match fs.dehydrate(&file.path) {
                Ok(bytes) => {
                    freed += bytes;
                    false
                }
                Err(error) => {
                    tracing::debug!(caminho = %file.path, %error, "não liberou");
                    true
                }
            }
        });
        tracing::info!(bytes = freed, "cache liberado");
        self.publish(&files, self.config.get().cache_limit_bytes())
    }

    fn publish(&self, files: &[local::CachedFile], limit: u64) -> CacheStatus {
        let usage = local::usage(files);
        let status = CacheStatus {
            active: true,
            used: usage.cached,
            pinned: usage.pinned,
            limit,
            files: usage.files,
        };
        let changed = {
            let mut current = self.status.lock().expect("lock");
            let changed = *current != status;
            *current = status.clone();
            changed
        };
        if changed {
            self.observer.cache_changed(&status);
        }
        status
    }
}
