//! Eventos do núcleo para a interface (`ui/src/app/core/ipc/events.ts`).

use engine::dto::{CacheStatus, MountStatus, SyncStatus, WriteStatus};
use engine::sync::SyncObserver;
use tauri::{AppHandle, Emitter};

pub const SYNC_STATUS: &str = "sync-status";
pub const LIBRARY_CHANGED: &str = "library-changed";
pub const ACTIVITY_CHANGED: &str = "activity-changed";
pub const MOUNT_STATUS: &str = "mount-status";
pub const CACHE_STATUS: &str = "cache-status";
pub const WRITE_STATUS: &str = "write-status";

pub struct TauriObserver(pub AppHandle);

impl SyncObserver for TauriObserver {
    fn status_changed(&self, status: &SyncStatus) {
        if let Err(error) = self.0.emit(SYNC_STATUS, status) {
            tracing::debug!(%error, "evento de sincronização não enviado");
        }
        crate::tray::refresh(&self.0);
    }

    fn library_changed(&self) {
        if let Err(error) = self.0.emit(LIBRARY_CHANGED, ()) {
            tracing::debug!(%error, "evento do acervo não enviado");
        }
    }

    fn activity_changed(&self) {
        if let Err(error) = self.0.emit(ACTIVITY_CHANGED, ()) {
            tracing::debug!(%error, "evento de atividade não enviado");
        }
    }

    fn mount_changed(&self, status: &MountStatus) {
        if let Err(error) = self.0.emit(MOUNT_STATUS, status) {
            tracing::debug!(%error, "evento da pasta não enviado");
        }
    }

    fn cache_changed(&self, status: &CacheStatus) {
        if let Err(error) = self.0.emit(CACHE_STATUS, status) {
            tracing::debug!(%error, "evento do cache não enviado");
        }
    }

    fn write_changed(&self, status: &WriteStatus) {
        if let Err(error) = self.0.emit(WRITE_STATUS, status) {
            tracing::debug!(%error, "evento da escrita não enviado");
        }
        crate::tray::refresh(&self.0);
    }
}
