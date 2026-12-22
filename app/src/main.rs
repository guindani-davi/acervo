// Sem janela de console no Windows em release.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod events;
mod tray;
mod window;

use std::sync::Arc;

use engine::Engine;
use engine::paths::AppPaths;
use tauri::{Manager, RunEvent};

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,acervo=debug,engine=debug,graph=debug".into()),
        )
        .init();

    let paths = AppPaths::system().expect("pasta de configuração do usuário");
    // `--minimized`: ao iniciar com o Windows, fica só na bandeja.
    let start_minimized = std::env::args().any(|arg| arg == "--minimized");

    let app = tauri::Builder::default()
        // Abrir o Acervo de novo só mostra a janela da instância que já está rodando.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            window::show_main(app);
        }))
        .invoke_handler(tauri::generate_handler![
            commands::accounts::list_accounts,
            commands::accounts::add_account,
            commands::accounts::cancel_login,
            commands::accounts::remove_account,
            commands::accounts::list_folder,
            commands::library::library_list,
            commands::library::library_search,
            commands::library::library_collisions,
            commands::library::library_overview,
            commands::library::sync_statuses,
            commands::library::sync_now,
            commands::library::get_settings,
            commands::library::save_settings,
        ])
        .setup(move |app| {
            let observer = Arc::new(events::TauriObserver(app.handle().clone()));
            let engine = Engine::for_system(&paths, observer)?;
            // Sincroniza ao abrir e depois a cada intervalo, enquanto o app estiver na bandeja.
            tauri::async_runtime::spawn(engine.sync.clone().run());
            app.manage(engine);
            tray::create(app.handle())?;
            if !start_minimized {
                window::show_main(app.handle());
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("erro ao iniciar o Acervo");

    app.run(|_app, event| {
        // Fechar a janela não encerra o app: o núcleo continua na bandeja. Só "Sair" encerra.
        if let RunEvent::ExitRequested {
            api, code: None, ..
        } = event
        {
            api.prevent_exit();
        }
    });
}

/// Os serviços do núcleo registrados no estado do Tauri.
pub(crate) fn engine(app: &tauri::AppHandle) -> Engine {
    app.state::<Engine>().inner().clone()
}
