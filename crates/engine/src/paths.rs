use std::path::PathBuf;

use directories::{ProjectDirs, UserDirs};

/// Pastas do app. No Windows: `%APPDATA%\Acervo\config` e `%LOCALAPPDATA%\Acervo\data`.
#[derive(Debug, Clone)]
pub struct AppPaths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    /// Pasta do Acervo no Explorer, se a configuração não disser outra: `%USERPROFILE%\Acervo`.
    pub default_mount_dir: PathBuf,
}

impl AppPaths {
    pub fn system() -> Option<Self> {
        let dirs = ProjectDirs::from("", "", "Acervo")?;
        let home = UserDirs::new()?.home_dir().to_path_buf();
        Some(Self {
            config_dir: dirs.config_dir().to_path_buf(),
            data_dir: dirs.data_local_dir().to_path_buf(),
            default_mount_dir: home.join("Acervo"),
        })
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    /// O log do app, refeito a cada abertura.
    pub fn log_file(&self) -> PathBuf {
        self.data_dir.join("acervo.log")
    }

    /// O índice do acervo. Pode ser apagado: é refeito na próxima sincronização.
    pub fn index_file(&self) -> PathBuf {
        self.data_dir.join("index.sqlite3")
    }
}
