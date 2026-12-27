//! Ícone na bandeja: sempre presente enquanto o Acervo roda. A dica mostra o estado e o menu
//! abre a janela, a pasta, pausa a sincronização e encerra.

use engine::Engine;
use engine::dto::{SyncState, SyncStatus, WriteStatus};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Result, Wry};

use crate::window;

const ID: &str = "acervo";
const PAUSE: &str = "pause";

/// O item de pausar, guardado para trocar o texto.
struct PauseItem(MenuItem<Wry>);

pub fn create(app: &AppHandle) -> Result<()> {
    let open = MenuItem::with_id(app, "open", "Abrir o Acervo", true, None::<&str>)?;
    let folder = MenuItem::with_id(app, "folder", "Abrir pasta Acervo", true, None::<&str>)?;
    let pause = MenuItem::with_id(app, PAUSE, "Pausar sincronização", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Sair", true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[
            &open,
            &folder,
            &PredefinedMenuItem::separator(app)?,
            &pause,
            &PredefinedMenuItem::separator(app)?,
            &quit,
        ],
    )?;
    app.manage(PauseItem(pause));

    let mut builder = TrayIconBuilder::with_id(ID)
        .tooltip("Acervo")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => window::show_main(app),
            "folder" => open_folder(app),
            PAUSE => toggle_pause(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                window::show_main(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    refresh(app);
    Ok(())
}

/// Atualiza a dica e o texto de pausar com o estado atual do núcleo.
pub fn refresh(app: &AppHandle) {
    let Some(engine) = app.try_state::<Engine>() else {
        return;
    };
    let paused = engine.is_paused();
    let text = tooltip(paused, &engine.sync.statuses(), &engine.write_status());
    if let Some(tray) = app.tray_by_id(ID) {
        let _ = tray.set_tooltip(Some(text));
    }
    if let Some(item) = app.try_state::<PauseItem>() {
        let label = if paused {
            "Retomar sincronização"
        } else {
            "Pausar sincronização"
        };
        let _ = item.0.set_text(label);
    }
}

fn open_folder(app: &AppHandle) {
    let Some(engine) = app.try_state::<Engine>() else {
        return;
    };
    if let Err(error) = open::that(engine.mount_path()) {
        tracing::warn!(%error, "não deu para abrir a pasta do Acervo");
    }
}

fn toggle_pause(app: &AppHandle) {
    if let Some(engine) = app.try_state::<Engine>() {
        engine.set_paused(!engine.is_paused());
    }
    refresh(app);
}

/// A dica do ícone: o que mais pede atenção primeiro.
fn tooltip(paused: bool, statuses: &[SyncStatus], write: &WriteStatus) -> String {
    let state = if paused {
        "Sincronização pausada".to_owned()
    } else if statuses
        .iter()
        .any(|status| status.state == SyncState::NeedsLogin)
    {
        "Uma conta precisa entrar de novo".to_owned()
    } else if !write.held.is_empty() {
        "Exclusões aguardando confirmação".to_owned()
    } else if statuses
        .iter()
        .any(|status| matches!(status.state, SyncState::Error { .. }))
    {
        "Erro ao sincronizar uma conta".to_owned()
    } else if write.current.is_some() || write.pending > 0 {
        let count = write.pending.max(1);
        let noun = if count == 1 { "item" } else { "itens" };
        format!("Enviando {count} {noun} para a nuvem")
    } else if statuses
        .iter()
        .any(|status| matches!(status.state, SyncState::Syncing { .. }))
    {
        "Buscando mudanças".to_owned()
    } else if statuses.is_empty() {
        "Nenhuma conta conectada".to_owned()
    } else {
        "Tudo sincronizado".to_owned()
    };
    format!("Acervo: {state}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(state: SyncState) -> SyncStatus {
        SyncStatus {
            account_id: "a".into(),
            email: "a@x".into(),
            state,
            last_sync_at: None,
        }
    }

    fn write(pending: u64) -> WriteStatus {
        WriteStatus {
            active: true,
            pending,
            current: None,
            held: Vec::new(),
            problems: Vec::new(),
        }
    }

    #[test]
    fn tooltip_puts_what_needs_attention_first() {
        let idle = [status(SyncState::Idle)];
        assert_eq!(
            tooltip(false, &idle, &write(0)),
            "Acervo: Tudo sincronizado"
        );
        assert_eq!(
            tooltip(false, &idle, &write(2)),
            "Acervo: Enviando 2 itens para a nuvem"
        );
        assert_eq!(
            tooltip(true, &idle, &write(2)),
            "Acervo: Sincronização pausada"
        );
        let login = [status(SyncState::Idle), status(SyncState::NeedsLogin)];
        assert_eq!(
            tooltip(false, &login, &write(2)),
            "Acervo: Uma conta precisa entrar de novo"
        );
        assert_eq!(
            tooltip(false, &[], &write(0)),
            "Acervo: Nenhuma conta conectada"
        );
    }
}
