//! `config.toml`: as contas conectadas e as preferências. Não guarda tokens.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::error::{EngineError, Result};

/// Pasta na raiz de cada OneDrive que forma o acervo.
pub const DEFAULT_BASE_FOLDER: &str = "Acervo";

/// Intervalo padrão entre sincronizações, em minutos.
pub const DEFAULT_SYNC_INTERVAL_MINUTES: u32 = 5;

/// Limite padrão do cache local, em GB.
pub const DEFAULT_CACHE_LIMIT_GB: u32 = 50;

/// Maior limite aceito, em GB.
pub const MAX_CACHE_LIMIT_GB: u32 = 100_000;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct AppConfig {
    /// Troca o client ID padrão (registro próprio no Entra).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    /// Minutos entre uma sincronização e outra (`None` = padrão).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_interval_minutes: Option<u32>,
    /// Onde fica a pasta do Acervo no Windows (`None` = `%USERPROFILE%\Acervo`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mount_path: Option<PathBuf>,
    /// Limite do cache local, em GB (`None` = padrão). Arquivos fixados não contam.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_limit_gb: Option<u32>,
    /// Padrões de arquivos que ficam só no computador (`None` = os padrões do app).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ignore: Option<Vec<String>>,
    /// Abre o Acervo na bandeja quando o Windows inicia (`None` = sim).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_with_windows: Option<bool>,
    #[serde(default, rename = "account")]
    pub accounts: Vec<AccountRecord>,
}

impl AppConfig {
    pub fn sync_interval_minutes(&self) -> u32 {
        self.sync_interval_minutes
            .unwrap_or(DEFAULT_SYNC_INTERVAL_MINUTES)
            .clamp(1, 24 * 60)
    }

    pub fn cache_limit_gb(&self) -> u32 {
        self.cache_limit_gb
            .unwrap_or(DEFAULT_CACHE_LIMIT_GB)
            .clamp(1, MAX_CACHE_LIMIT_GB)
    }

    pub fn start_with_windows(&self) -> bool {
        self.start_with_windows.unwrap_or(true)
    }

    /// Padrões ignorados pela escrita.
    pub fn ignore_patterns(&self) -> Vec<String> {
        match &self.ignore {
            Some(patterns) => patterns.clone(),
            None => crate::write_rules::DEFAULT_IGNORE
                .iter()
                .map(|pattern| (*pattern).to_owned())
                .collect(),
        }
    }

    /// O limite em bytes (GB de 1024³, como o Windows e a interface mostram).
    pub fn cache_limit_bytes(&self) -> u64 {
        u64::from(self.cache_limit_gb()) << 30
    }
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

/// A configuração em memória, compartilhada entre os serviços, gravada no arquivo a cada mudança.
#[derive(Debug)]
pub struct ConfigStore {
    file: ConfigFile,
    config: Mutex<AppConfig>,
}

impl ConfigStore {
    pub fn load(file: ConfigFile) -> Result<Self> {
        let config = file.load()?;
        Ok(Self {
            file,
            config: Mutex::new(config),
        })
    }

    /// Uma cópia da configuração atual.
    pub fn get(&self) -> AppConfig {
        self.config.lock().expect("lock da configuração").clone()
    }

    /// Altera e grava. Se a gravação falhar, a memória volta ao que era.
    pub fn update<T>(&self, change: impl FnOnce(&mut AppConfig) -> Result<T>) -> Result<T> {
        let mut config = self.config.lock().expect("lock da configuração");
        let mut next = config.clone();
        let value = change(&mut next)?;
        self.file.save(&next)?;
        *config = next;
        Ok(value)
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
            sync_interval_minutes: Some(10),
            mount_path: None,
            cache_limit_gb: Some(80),
            ignore: Some(vec!["*.nsp".into(), "*.iso".into()]),
            start_with_windows: Some(false),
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
    fn sync_interval_has_default_and_limits() {
        let mut config = AppConfig::default();
        assert_eq!(config.sync_interval_minutes(), 5);
        config.sync_interval_minutes = Some(0);
        assert_eq!(config.sync_interval_minutes(), 1);
    }

    #[test]
    fn cache_limit_has_default_and_limits() {
        let mut config = AppConfig::default();
        assert_eq!(config.cache_limit_gb(), 50);
        assert_eq!(config.cache_limit_bytes(), 50 << 30);
        config.cache_limit_gb = Some(0);
        assert_eq!(config.cache_limit_gb(), 1);
    }

    #[test]
    fn failed_save_keeps_previous_config() {
        let dir = tempfile::tempdir().unwrap();
        // Um diretório no lugar do arquivo faz a gravação falhar.
        std::fs::create_dir(dir.path().join("config.toml")).unwrap();
        std::fs::create_dir(dir.path().join("config.toml.tmp")).unwrap();
        let store = ConfigStore {
            file: ConfigFile::new(dir.path().join("config.toml")),
            config: Mutex::new(AppConfig::default()),
        };

        let result = store.update(|config| {
            config.sync_interval_minutes = Some(30);
            Ok(())
        });

        assert!(result.is_err());
        assert_eq!(store.get().sync_interval_minutes, None);
    }

    #[test]
    fn base_folder_defaults_to_acervo() {
        let config: AppConfig = toml::from_str("[[account]]\nid = 'u1'\nemail = 'a@b'\n").unwrap();
        assert_eq!(config.accounts[0].base_folder, "Acervo");
    }
}
