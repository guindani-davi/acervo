use engine::dto::{ActivitySnapshot, CacheStatus, CommandError, MountStatus, WriteStatus};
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

fn open_failed(error: impl std::fmt::Display) -> CommandError {
    CommandError {
        code: "open_failed".into(),
        message: format!("não foi possível abrir a pasta: {error}"),
    }
}

/// Abre a pasta do Acervo no Explorer.
#[tauri::command]
pub fn open_mount_folder(app: AppHandle) -> CommandResult<()> {
    open::that(crate::engine(&app).mount_path()).map_err(open_failed)
}

/// Mostra um item do acervo no Explorer: a pasta aberta, ou o arquivo selecionado na pasta dele.
/// O próprio Explorer cria os placeholders do caminho ao abrir (o app não precisa).
#[tauri::command]
pub fn reveal_path(app: AppHandle, path: String, is_folder: bool) -> CommandResult<()> {
    let full = crate::engine(&app).local_path(&path);
    if is_folder {
        return open::that(full).map_err(open_failed);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("explorer")
            .raw_arg(format!("/select,\"{}\"", full.display()))
            .spawn()
            .map(drop)
            .map_err(open_failed)
    }
    #[cfg(not(windows))]
    {
        open::that(full.parent().unwrap_or(&full)).map_err(open_failed)
    }
}

#[tauri::command]
pub fn cache_status(app: AppHandle) -> CacheStatus {
    crate::engine(&app).cache.status()
}

/// Libera tudo que não está fixado. Percorre o disco: roda fora das threads do runtime.
#[tauri::command]
pub async fn cache_free_all(app: AppHandle) -> CommandResult<CacheStatus> {
    let cache = crate::engine(&app).cache;
    tokio::task::spawn_blocking(move || cache.free_all())
        .await
        .map_err(|error| CommandError {
            code: "internal".into(),
            message: error.to_string(),
        })
}

/// "Sempre manter neste dispositivo": o download acontece em segundo plano.
#[tauri::command]
pub fn pin_path(app: AppHandle, path: String) -> CommandResult<()> {
    Ok(crate::engine(&app).pin(&path)?)
}

/// "Liberar espaço": acontece em segundo plano.
#[tauri::command]
pub fn free_path(app: AppHandle, path: String) -> CommandResult<()> {
    Ok(crate::engine(&app).free(&path)?)
}

/// O andamento da escrita: fila, exclusões esperando confirmação e problemas.
#[tauri::command]
pub fn write_status(app: AppHandle) -> WriteStatus {
    crate::engine(&app).write_status()
}

/// "Apagar na nuvem": confirma as exclusões em massa.
#[tauri::command]
pub fn confirm_deletes(app: AppHandle) -> CommandResult<WriteStatus> {
    let engine = crate::engine(&app);
    engine.confirm_deletes()?;
    Ok(engine.write_status())
}

/// "Restaurar": desfaz as exclusões em massa (os itens voltam para a pasta).
#[tauri::command]
pub fn restore_deletes(app: AppHandle) -> CommandResult<WriteStatus> {
    let engine = crate::engine(&app);
    engine.restore_deletes()?;
    Ok(engine.write_status())
}
