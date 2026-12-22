use engine::accounts::LOGIN_TIMEOUT;
use engine::dto::{AccountSummary, FolderListing};
use tauri::AppHandle;

use super::CommandResult;

#[tauri::command]
pub async fn list_accounts(app: AppHandle) -> CommandResult<Vec<AccountSummary>> {
    Ok(crate::engine(&app).accounts.list_accounts().await)
}

/// Abre o login no navegador padrão e espera a pessoa concluir.
#[tauri::command]
pub async fn add_account(app: AppHandle) -> CommandResult<AccountSummary> {
    let engine = crate::engine(&app);
    let account = engine
        .accounts
        .add_account(|url| open::that(url.as_str()), LOGIN_TIMEOUT)
        .await?;
    // Conta nova (ou que voltou a entrar): sincroniza já.
    engine.sync.request_sync();
    Ok(account)
}

#[tauri::command]
pub fn cancel_login(app: AppHandle) {
    crate::engine(&app).accounts.cancel_login();
}

#[tauri::command]
pub async fn remove_account(app: AppHandle, account_id: String) -> CommandResult<()> {
    Ok(crate::engine(&app).remove_account(&account_id).await?)
}

#[tauri::command]
pub async fn list_folder(
    app: AppHandle,
    account_id: String,
    path: String,
) -> CommandResult<FolderListing> {
    Ok(crate::engine(&app)
        .accounts
        .list_folder(&account_id, &path)
        .await?)
}
