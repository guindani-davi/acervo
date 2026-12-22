use std::path::PathBuf;

use directories::ProjectDirs;

/// Pastas do app. No Windows: `%APPDATA%\Acervo\config` e `%LOCALAPPDATA%\Acervo\data`.
#[derive(Debug, Clone)]
pub struct AppPaths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
}

impl AppPaths {
    pub fn system() -> Option<Self> {
        let dirs = ProjectDirs::from("", "", "Acervo")?;
        Some(Self {
            config_dir: dirs.config_dir().to_path_buf(),
            data_dir: dirs.data_local_dir().to_path_buf(),
        })
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    /// O índice do acervo. Pode ser apagado: é refeito na próxima sincronização.
    pub fn index_file(&self) -> PathBuf {
        self.data_dir.join("index.sqlite3")
    }
}
