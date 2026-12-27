use engine::dto::{
    CollisionReport, CommandError, LibraryListing, LibraryOverview, SearchResults, Settings,
    SyncStatus,
};
use engine::library::Library;
use tauri::AppHandle;

use super::CommandResult;

/// As consultas ao índice são síncronas: rodam fora das threads do runtime.
async fn with_library<T: Send + 'static>(
    app: &AppHandle,
    work: impl FnOnce(&Library) -> engine::Result<T> + Send + 'static,
) -> CommandResult<T> {
    let library = crate::engine(app).library;
    tokio::task::spawn_blocking(move || work(&library))
        .await
        .map_err(|error| CommandError {
            code: "internal".into(),
            message: error.to_string(),
        })?
        .map_err(Into::into)
}

/// Lista uma pasta do acervo, com o que está no computador em cada item.
#[tauri::command]
pub async fn library_list(app: AppHandle, path: String) -> CommandResult<LibraryListing> {
    let engine = crate::engine(&app);
    with_library(&app, move |library| {
        let mut listing = library.list(&path)?;
        engine.annotate(&mut listing.entries);
        Ok(listing)
    })
    .await
}

#[tauri::command]
pub async fn library_search(app: AppHandle, query: String) -> CommandResult<SearchResults> {
    let engine = crate::engine(&app);
    with_library(&app, move |library| {
        let mut results = library.search(&query)?;
        engine.annotate(&mut results.entries);
        Ok(results)
    })
    .await
}

#[tauri::command]
pub async fn library_collisions(app: AppHandle) -> CommandResult<CollisionReport> {
    with_library(&app, |library| library.collisions()).await
}

#[tauri::command]
pub async fn library_overview(app: AppHandle) -> CommandResult<LibraryOverview> {
    with_library(&app, |library| library.overview()).await
}

#[tauri::command]
pub fn sync_statuses(app: AppHandle) -> Vec<SyncStatus> {
    crate::engine(&app).sync.statuses()
}

#[tauri::command]
pub fn sync_now(app: AppHandle) {
    crate::engine(&app).sync.request_sync();
}

#[tauri::command]
pub fn get_settings(app: AppHandle) -> Settings {
    crate::engine(&app).settings()
}

#[tauri::command]
pub fn save_settings(app: AppHandle, settings: Settings) -> CommandResult<Settings> {
    let saved = crate::engine(&app).save_settings(&settings)?;
    crate::autostart::apply(saved.start_with_windows);
    Ok(saved)
}
