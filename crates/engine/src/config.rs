//! `config.toml`: as contas conectadas e as preferências. Não guarda tokens.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{EngineError, Result};

/// Pasta na raiz de cada OneDrive que forma o acervo.
pub const DEFAULT_BASE_FOLDER: &str = "Acervo";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct AppConfig {
    /// Troca o client ID padrão (registro próprio no Entra).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, rename = "account")]
    pub accounts: Vec<AccountRecord>,
}

/// Uma conta conectada.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct AccountRecord {
    /// ID do usuário no Graph (`/me`); também é a chave do refresh token no cofre.
    pub id: String,
    pub email: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default = "default_base_folder")]
    pub base_folder: String,
}

fn default_base_folder() -> String {
    DEFAULT_BASE_FOLDER.to_owned()
}

/// Lê e grava o `config.toml`. A gravação é atômica (arquivo temporário + rename), para um
/// desligamento no meio não corromper a configuração.
#[derive(Debug, Clone)]
pub struct ConfigFile {
    path: PathBuf,
}

impl ConfigFile {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Sem arquivo, a configuração começa vazia.
    pub fn load(&self) -> Result<AppConfig> {
        match std::fs::read_to_string(&self.path) {
            Ok(text) => {
                toml::from_str(&text).map_err(|error| EngineError::Config(error.to_string()))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(AppConfig::default()),
            Err(error) => Err(EngineError::Config(error.to_string())),
        }
    }

    pub fn save(&self, config: &AppConfig) -> Result<()> {
        let to_error = |error: std::io::Error| EngineError::Config(error.to_string());
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(to_error)?;
        }
        let text = toml::to_string_pretty(config)
            .map_err(|error| EngineError::Config(error.to_string()))?;
        let temp = self.path.with_extension("toml.tmp");
        std::fs::write(&temp, text).map_err(to_error)?;
        std::fs::rename(&temp, &self.path).map_err(to_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_is_empty_config() {
        let dir = tempfile::tempdir().unwrap();
        let file = ConfigFile::new(dir.path().join("config.toml"));
        assert_eq!(file.load().unwrap(), AppConfig::default());
    }

    #[test]
    fn round_trips_accounts() {
        let dir = tempfile::tempdir().unwrap();
        let file = ConfigFile::new(dir.path().join("sub/config.toml"));
        let config = AppConfig {
            client_id: None,
            accounts: vec![AccountRecord {
                id: "u1".into(),
                email: "a@outlook.com".into(),
                display_name: Some("A".into()),
                base_folder: "Acervo".into(),
            }],
        };

        file.save(&config).unwrap();

        assert_eq!(file.load().unwrap(), config);
        let text = std::fs::read_to_string(file.path()).unwrap();
        assert!(text.contains("[[account]]"), "{text}");
    }

    #[test]
    fn base_folder_defaults_to_acervo() {
        let config: AppConfig = toml::from_str("[[account]]\nid = 'u1'\nemail = 'a@b'\n").unwrap();
        assert_eq!(config.accounts[0].base_folder, "Acervo");
    }
}
