// Sem janela de console no Windows em release.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autostart;
mod commands;
mod events;
mod tray;
mod uninstall;
mod window;

use std::sync::Arc;

use engine::Engine;
use engine::paths::AppPaths;
use tauri::{Manager, RunEvent};

/// Log no terminal e em `%LOCALAPPDATA%\Acervo\data\acervo.log` (o app não tem console em
/// release). O arquivo recomeça a cada abertura, para não crescer sem limite; o anterior fica em
/// `acervo.log.1`. Devolve a trava da instância, que vale enquanto o processo roda.
fn init_logging(paths: &AppPaths) -> Option<std::fs::File> {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;

    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "info,acervo=debug,engine=debug,graph=debug,mount=debug".into());
    let _ = std::fs::create_dir_all(&paths.data_dir);
    // Abrir o Acervo com ele já aberto não pode mexer nos logs: a segunda instância só avisa a
    // primeira e fecha, e trocar o arquivo levava junto o log da que estava rodando (30/12).
    let lock = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(paths.data_dir.join("acervo.lock"))
        .ok()
        .filter(|lock| lock.try_lock().is_ok());
    let file = lock.as_ref().and_then(|_| {
        // O log da sessão anterior fica em `acervo.log.1`, para o que aconteceu antes de reabrir
        // (uma atualização, o Windows reiniciando) não se perder.
        let _ = std::fs::rename(paths.log_file(), paths.log_file().with_extension("log.1"));
        std::fs::File::create(paths.log_file()).ok()
    });
    tracing_subscriber::registry()
        .with(filter)
        .with(tracing_subscriber::fmt::layer())
        .with(file.map(|file| {
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(std::sync::Mutex::new(file))
        }))
        .init();
    lock
}

fn main() {
    let paths = AppPaths::system().expect("pasta de configuração do usuário");
    let _instance = init_logging(&paths);

    // Chamado pelo desinstalador: desfaz a pasta e sai, sem abrir nada.
    if std::env::args().any(|arg| arg == "--uninstall") {
        let purge = std::env::args().any(|arg| arg == "--purge");
        std::process::exit(uninstall::run(&paths, purge));
    }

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
            commands::mount::mount_status,
            commands::mount::activity_snapshot,
            commands::mount::open_mount_folder,
            commands::mount::reveal_path,
            commands::mount::cache_status,
            commands::mount::cache_free_all,
            commands::mount::pin_path,
            commands::mount::free_path,
            commands::mount::write_status,
            commands::mount::confirm_deletes,
            commands::mount::restore_deletes,
        ])
        .setup(move |app| {
            let observer = Arc::new(events::TauriObserver(app.handle().clone()));
            let engine = Engine::for_system(&paths, observer)?;
            // Sincroniza ao abrir e depois a cada intervalo, enquanto o app estiver na bandeja.
            tauri::async_runtime::spawn(engine.sync.clone().run());
            start_mount(&engine);
            autostart::apply(engine.settings().start_with_windows);
            app.manage(engine);
            tray::create(app.handle())?;
            if !start_minimized {
                window::show_main(app.handle());
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("erro ao iniciar o Acervo");

    app.run(|app, event| match event {
        // Fechar a janela não encerra o app: o núcleo continua na bandeja. Só "Sair" encerra.
        RunEvent::ExitRequested {
            api, code: None, ..
        } => api.prevent_exit(),
        RunEvent::Exit => {
            if let Some(engine) = app.try_state::<Engine>() {
                engine.stop_mount();
            }
        }
        _ => {}
    });
}

/// Conecta a pasta do Acervo no Explorer, fora da thread principal (o registro pode demorar).
fn start_mount(engine: &Engine) {
    let engine = engine.clone();
    let runtime = tauri::async_runtime::handle().inner().clone();
    // O ícone da pasta no Explorer é o do próprio executável.
    let icon = std::env::current_exe()
        .map(|exe| format!("{},0", exe.display()))
        .unwrap_or_default();
    std::thread::spawn(move || engine.start_mount(runtime, icon));
}

/// Os serviços do núcleo registrados no estado do Tauri.
pub(crate) fn engine(app: &tauri::AppHandle) -> Engine {
    app.state::<Engine>().inner().clone()
}
