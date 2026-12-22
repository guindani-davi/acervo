use engine::dto::{ActivitySnapshot, CommandError, MountStatus};
use tauri::AppHandle;

use super::CommandResult;

#[tauri::command]
pub fn mount_status(app: AppHandle) -> MountStatus {
    crate::engine(&app).mount_status()
}

#[tauri::command]
pub fn activity_snapshot(app: AppHandle) -> ActivitySnapshot {
    crate::engine(&app).activity_snapshot()
}

/// Abre a pasta do Acervo no Explorer.
#[tauri::command]
pub fn open_mount_folder(app: AppHandle) -> CommandResult<()> {
    open::that(crate::engine(&app).mount_path()).map_err(|error| CommandError {
        code: "open_failed".into(),
        message: format!("não foi possível abrir a pasta: {error}"),
    })
}
