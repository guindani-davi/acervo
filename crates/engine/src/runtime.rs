//! Monta os serviços do núcleo juntos (configuração, contas, índice, sincronização e leitura do
//! acervo), para o app e a CLI usarem a mesma montagem.

use std::sync::Arc;

use crate::accounts::AccountService;
use crate::config::{ConfigFile, ConfigStore};
use crate::dto::Settings;
use crate::error::Result;
use crate::index::Index;
use crate::library::Library;
use crate::paths::AppPaths;
use crate::sync::{SyncObserver, SyncService};

#[derive(Clone)]
pub struct Engine {
    pub config: Arc<ConfigStore>,
    pub accounts: Arc<AccountService>,
    pub index: Arc<Index>,
    pub library: Arc<Library>,
    pub sync: Arc<SyncService>,
}

impl Engine {
    /// Os serviços reais: configuração e índice nas pastas do sistema, tokens no cofre.
    pub fn for_system(paths: &AppPaths, observer: Arc<dyn SyncObserver>) -> Result<Self> {
        let config = Arc::new(ConfigStore::load(ConfigFile::new(paths.config_file()))?);
        let accounts = Arc::new(AccountService::for_system_with(config.clone())?);
        let index = Arc::new(Index::open(&paths.index_file())?);
        Ok(Self::assemble(config, accounts, index, observer))
    }

    pub fn assemble(
        config: Arc<ConfigStore>,
        accounts: Arc<AccountService>,
        index: Arc<Index>,
        observer: Arc<dyn SyncObserver>,
    ) -> Self {
        Self {
            library: Arc::new(Library::new(index.clone(), config.clone())),
            sync: Arc::new(SyncService::new(
                accounts.clone(),
                config.clone(),
                index.clone(),
                observer,
            )),
            config,
            accounts,
            index,
        }
    }

    /// Desconecta a conta e tira o que era dela do índice.
    pub async fn remove_account(&self, account_id: &str) -> Result<()> {
        self.accounts.remove_account(account_id).await?;
        self.sync.forget_account(account_id)
    }

    pub fn settings(&self) -> Settings {
        Settings {
            sync_interval_minutes: self.config.get().sync_interval_minutes(),
        }
    }

    /// Grava as preferências; o novo intervalo vale a partir da próxima espera.
    pub fn save_settings(&self, settings: &Settings) -> Result<Settings> {
        self.config.update(|config| {
            config.sync_interval_minutes = Some(settings.sync_interval_minutes.clamp(1, 24 * 60));
            Ok(())
        })?;
        self.sync.request_sync();
        Ok(self.settings())
    }
}
