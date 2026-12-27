//! "Iniciar com o Windows": uma entrada em `HKCU\...\Run` que abre o Acervo só na bandeja.
//!
//! A versão de desenvolvimento nunca se registra, para a entrada não apontar para a pasta do
//! repositório.

/// Nome da entrada na lista de programas que abrem com o Windows.
#[cfg(windows)]
const VALUE: &str = "Acervo";
#[cfg(windows)]
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// Deixa o registro igual à preferência.
pub fn apply(enabled: bool) {
    #[cfg(all(windows, not(debug_assertions)))]
    {
        if let Err(error) = set(enabled) {
            tracing::warn!(%error, enabled, "não deu para ajustar o iniciar com o Windows");
        }
    }
    #[cfg(not(all(windows, not(debug_assertions))))]
    tracing::debug!(
        enabled,
        "iniciar com o Windows não se aplica nesta compilação"
    );
}

#[cfg(all(windows, not(debug_assertions)))]
fn set(enabled: bool) -> Result<(), String> {
    let key = windows_registry::CURRENT_USER
        .create(RUN_KEY)
        .map_err(|error| error.to_string())?;
    if enabled {
        let exe = std::env::current_exe().map_err(|error| error.to_string())?;
        key.set_string(VALUE, format!("\"{}\" --minimized", exe.display()))
            .map_err(|error| error.to_string())
    } else if key.get_string(VALUE).is_ok() {
        key.remove_value(VALUE).map_err(|error| error.to_string())
    } else {
        Ok(())
    }
}

/// Tira a entrada, em qualquer compilação (usado ao desinstalar).
pub fn remove() {
    #[cfg(windows)]
    {
        let removed = windows_registry::CURRENT_USER
            .create(RUN_KEY)
            .and_then(|key| match key.get_string(VALUE) {
                Ok(_) => key.remove_value(VALUE),
                Err(_) => Ok(()),
            });
        if let Err(error) = removed {
            tracing::warn!(%error, "não deu para tirar o Acervo da inicialização");
        }
    }
}
