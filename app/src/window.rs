//! A janela principal existe só enquanto está aberta. Ao fechar, ela é destruída e o WebView
//! libera a memória; o núcleo segue rodando na bandeja.

use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};

pub const MAIN: &str = "main";

/// Mostra a janela, criando-a se preciso.
pub fn show_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return;
    }
    let built = WebviewWindowBuilder::new(app, MAIN, WebviewUrl::App("index.html".into()))
        .title("Acervo")
        .inner_size(1100.0, 720.0)
        .min_inner_size(640.0, 480.0)
        .center()
        .build();
    if let Err(error) = built {
        tracing::error!(%error, "não foi possível abrir a janela");
    }
}
