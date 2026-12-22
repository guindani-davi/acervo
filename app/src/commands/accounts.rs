use engine::accounts::LOGIN_TIMEOUT;
use engine::dto::{AccountSummary, CommandError, FolderListing};
use tauri::AppHandle;

type CommandResult<T> = Result<T, CommandError>;

#[tauri::command]
pub async fn list_accounts(app: AppHandle) -> CommandResult<Vec<AccountSummary>> {
    Ok(crate::accounts(&app).list_accounts().await)
}

/// Abre o login no navegador padrão e espera a pessoa concluir.
#[tauri::command]
pub async fn add_account(app: AppHandle) -> CommandResult<AccountSummary> {
    let service = crate::accounts(&app);
    Ok(service
        .add_account(|url| open::that(url.as_str()), LOGIN_TIMEOUT)
        .await?)
}

#[tauri::command]
pub fn cancel_login(app: AppHandle) {
    crate::accounts(&app).cancel_login();
}

#[tauri::command]
pub async fn remove_account(app: AppHandle, account_id: String) -> CommandResult<()> {
    Ok(crate::accounts(&app).remove_account(&account_id).await?)
}

#[tauri::command]
pub async fn list_folder(
    app: AppHandle,
    account_id: String,
    path: String,
) -> CommandResult<FolderListing> {
    Ok(crate::accounts(&app)
        .list_folder(&account_id, &path)
        .await?)
}
