//! `acervo.exe --uninstall [--purge]`: chamado pelo desinstalador, com o app já fechado.
//!
//! Desfaz o registro da pasta no Windows e tira o Acervo da inicialização. Com `--purge`
//! (a caixa "apagar dados" do desinstalador), também apaga os tokens do Gerenciador de
//! Credenciais; as pastas de dados ficam por conta do desinstalador. Os arquivos que já estão
//! na pasta Acervo continuam lá.

use engine::config::ConfigFile;
use engine::paths::AppPaths;
use engine::tokens::{KeyringTokenStore, TokenStore};

pub fn run(paths: &AppPaths, purge: bool) -> i32 {
    let config = match ConfigFile::new(paths.config_file()).load() {
        Ok(config) => config,
        Err(error) => {
            tracing::warn!(%error, "configuração ilegível; usando a pasta padrão");
            Default::default()
        }
    };
    let folder = config
        .mount_path
        .clone()
        .unwrap_or_else(|| paths.default_mount_dir.clone());

    let mut code = 0;
    match mount::unregister(&folder) {
        Ok(()) => tracing::info!(pasta = %folder.display(), "registro da pasta desfeito"),
        Err(error) => {
            tracing::warn!(%error, "não deu para desfazer o registro da pasta");
            code = 1;
        }
    }
    crate::autostart::remove();
    if purge {
        for account in &config.accounts {
            if let Err(error) = KeyringTokenStore.delete(&account.id) {
                tracing::warn!(%error, "token não apagado do cofre");
            }
        }
        tracing::info!(contas = config.accounts.len(), "tokens apagados do cofre");
    }
    code
}
