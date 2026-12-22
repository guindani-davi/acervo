//! Contas conectadas: login, tokens, situação e listagem de pastas.

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use graph::{AuthConfig, GraphClient, GraphError, OAuthClient, TokenSet};
use tokio::sync::Notify;
use url::Url;

use crate::config::{AccountRecord, ConfigFile, ConfigStore, DEFAULT_BASE_FOLDER};
use crate::dto::{AccountStatus, AccountSummary, FolderEntry, FolderListing, QuotaInfo};
use crate::error::{EngineError, Result};
use crate::paths::AppPaths;
use crate::tokens::{KeyringTokenStore, TokenStore};

/// Tempo para a pessoa concluir o login no navegador.
pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(5 * 60);

pub struct AccountService {
    oauth: OAuthClient,
    graph: GraphClient,
    config: Arc<ConfigStore>,
    tokens: Arc<dyn TokenStore>,
    /// Access tokens em memória, por conta. Também serializa as renovações.
    sessions: tokio::sync::Mutex<HashMap<String, TokenSet>>,
    /// Login em andamento (só um por vez); notificar cancela.
    pending_login: Mutex<Option<Arc<Notify>>>,
}

impl AccountService {
    pub fn new(
        oauth: OAuthClient,
        graph: GraphClient,
        config: Arc<ConfigStore>,
        tokens: Arc<dyn TokenStore>,
    ) -> Result<Self> {
        Ok(Self {
            oauth,
            graph,
            config,
            tokens,
            sessions: tokio::sync::Mutex::new(HashMap::new()),
            pending_login: Mutex::new(None),
        })
    }

    /// Serviço real: configuração nas pastas do sistema, tokens no cofre do sistema.
    pub fn for_system(paths: &AppPaths) -> Result<Self> {
        let config = Arc::new(ConfigStore::load(ConfigFile::new(paths.config_file()))?);
        Self::for_system_with(config)
    }

    /// Como [`Self::for_system`], com a configuração já carregada (compartilhada com outros serviços).
    pub fn for_system_with(config: Arc<ConfigStore>) -> Result<Self> {
        let client_id = config.get().client_id;
        let http = reqwest::Client::builder()
            .user_agent(concat!("Acervo/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(15))
            .build()
            .map_err(|error| EngineError::Graph(error.into()))?;
        let auth = client_id.map(AuthConfig::new).unwrap_or_default();
        Self::new(
            OAuthClient::new(http.clone(), auth),
            GraphClient::new(http),
            config,
            Arc::new(KeyringTokenStore),
        )
    }

    /// Conecta uma conta: abre o login no navegador e espera a pessoa concluir. Se a conta já
    /// estava conectada, só troca os tokens.
    pub async fn add_account<F>(&self, open_browser: F, timeout: Duration) -> Result<AccountSummary>
    where
        F: FnOnce(&Url) -> io::Result<()>,
    {
        let cancel = self.start_login()?;
        let _finish = FinishLogin(&self.pending_login);

        let tokens = tokio::select! {
            result = self.oauth.login_interactive(open_browser, timeout) => result?,
            () = cancel.notified() => return Err(EngineError::LoginCancelled),
        };
        let refresh_token = tokens.refresh_token.clone().ok_or_else(|| {
            EngineError::Graph(GraphError::Login(
                "a Microsoft não enviou o refresh token".into(),
            ))
        })?;
        let user = self.graph.me(&tokens.access_token).await?;
        let drive = self.graph.drive(&tokens.access_token).await?;

        self.tokens.save(&user.id, &refresh_token)?;
        let record = self.upsert_record(AccountRecord {
            id: user.id.clone(),
            email: user.email(),
            display_name: user.display_name.clone(),
            base_folder: DEFAULT_BASE_FOLDER.to_owned(),
        })?;
        self.sessions.lock().await.insert(user.id, tokens);

        Ok(summary(
            &record,
            AccountStatus::Ready,
            drive.quota.map(QuotaInfo::from),
        ))
    }

    /// Cancela o login em andamento, se houver.
    pub fn cancel_login(&self) {
        if let Some(cancel) = self.pending_login.lock().expect("lock").as_ref() {
            cancel.notify_one();
        }
    }

    /// Todas as contas, com a situação e o espaço consultados agora (em paralelo).
    pub async fn list_accounts(&self) -> Vec<AccountSummary> {
        let records = self.records();
        futures::future::join_all(records.iter().map(|record| self.current_summary(record))).await
    }

    /// Desconecta a conta: apaga o refresh token e tira da configuração. Os arquivos no OneDrive
    /// não são tocados.
    pub async fn remove_account(&self, account_id: &str) -> Result<()> {
        self.config.update(|config| {
            let before = config.accounts.len();
            config.accounts.retain(|record| record.id != account_id);
            if config.accounts.len() == before {
                return Err(EngineError::AccountNotFound);
            }
            Ok(())
        })?;
        self.sessions.lock().await.remove(account_id);
        self.tokens.delete(account_id)
    }

    /// Conteúdo de uma pasta da conta, relativo à pasta-base. Pastas primeiro, depois por nome.
    pub async fn list_folder(
        &self,
        account_id: &str,
        relative_path: &str,
    ) -> Result<FolderListing> {
        let record = self.record(account_id)?;
        let relative = normalize_relative(relative_path)?;
        let full = if relative.is_empty() {
            record.base_folder.clone()
        } else {
            format!("{}/{relative}", record.base_folder)
        };
        let token = self.access_token(account_id).await?;
        let items =
            self.graph
                .children_by_path(&token, &full)
                .await
                .map_err(|error| match error {
                    GraphError::NotFound(_) => EngineError::FolderNotFound(full.clone()),
                    other => other.into(),
                })?;

        let mut entries: Vec<FolderEntry> = items.into_iter().map(FolderEntry::from).collect();
        entries.sort_by(|a, b| {
            b.is_folder
                .cmp(&a.is_folder)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        Ok(FolderListing {
            account_id: account_id.to_owned(),
            path: relative,
            entries,
        })
    }

    /// Access token válido da conta, renovando com o refresh token quando preciso.
    pub async fn access_token(&self, account_id: &str) -> Result<String> {
        let mut sessions = self.sessions.lock().await;
        if let Some(tokens) = sessions.get(account_id).filter(|tokens| tokens.is_fresh()) {
            return Ok(tokens.access_token.clone());
        }
        let refresh_token = self
            .tokens
            .load(account_id)?
            .ok_or(EngineError::NeedsLogin)?;
        let tokens = match self.oauth.refresh(&refresh_token).await {
            Ok(tokens) => tokens,
            Err(error) => {
                sessions.remove(account_id);
                return Err(error.into());
            }
        };
        if let Some(rotated) = tokens.refresh_token.as_deref() {
            self.tokens.save(account_id, rotated)?;
        }
        let access_token = tokens.access_token.clone();
        sessions.insert(account_id.to_owned(), tokens);
        Ok(access_token)
    }

    async fn current_summary(&self, record: &AccountRecord) -> AccountSummary {
        let drive = match self.access_token(&record.id).await {
            Ok(token) => self.graph.drive(&token).await.map_err(EngineError::from),
            Err(error) => Err(error),
        };
        match drive {
            Ok(drive) => summary(
                record,
                AccountStatus::Ready,
                drive.quota.map(QuotaInfo::from),
            ),
            Err(EngineError::NeedsLogin) => summary(record, AccountStatus::NeedsLogin, None),
            Err(error) => {
                tracing::warn!(account = %record.email, %error, "conta indisponível");
                summary(
                    record,
                    AccountStatus::Unavailable {
                        message: error.to_string(),
                    },
                    None,
                )
            }
        }
    }

    fn start_login(&self) -> Result<Arc<Notify>> {
        let mut pending = self.pending_login.lock().expect("lock");
        if pending.is_some() {
            return Err(EngineError::LoginInProgress);
        }
        let cancel = Arc::new(Notify::new());
        *pending = Some(cancel.clone());
        Ok(cancel)
    }

    /// Grava a conta; se já existia, mantém a pasta-base escolhida.
    fn upsert_record(&self, mut record: AccountRecord) -> Result<AccountRecord> {
        self.config.update(|config| {
            match config
                .accounts
                .iter_mut()
                .find(|existing| existing.id == record.id)
            {
                Some(existing) => {
                    record.base_folder = existing.base_folder.clone();
                    *existing = record.clone();
                }
                None => config.accounts.push(record.clone()),
            }
            Ok(record)
        })
    }

    /// As contas conectadas, na ordem em que foram adicionadas.
    pub fn records(&self) -> Vec<AccountRecord> {
        self.config.get().accounts
    }

    /// O cliente do Graph, para outros serviços usarem com [`Self::access_token`].
    pub fn graph(&self) -> &GraphClient {
        &self.graph
    }

    pub fn record(&self, account_id: &str) -> Result<AccountRecord> {
        self.records()
            .into_iter()
            .find(|record| record.id == account_id)
            .ok_or(EngineError::AccountNotFound)
    }
}

/// Libera a vaga de login ao terminar, com sucesso, erro ou cancelamento.
struct FinishLogin<'a>(&'a Mutex<Option<Arc<Notify>>>);

impl Drop for FinishLogin<'_> {
    fn drop(&mut self) {
        *self.0.lock().expect("lock") = None;
    }
}

fn summary(
    record: &AccountRecord,
    status: AccountStatus,
    quota: Option<QuotaInfo>,
) -> AccountSummary {
    AccountSummary {
        id: record.id.clone(),
        email: record.email.clone(),
        display_name: record.display_name.clone(),
        base_folder: record.base_folder.clone(),
        status,
        quota,
    }
}

/// `"/jogos//snes/"` → `"jogos/snes"`. Recusa `..` e `.`, que sairiam da pasta-base.
fn normalize_relative(path: &str) -> Result<String> {
    let segments: Vec<&str> = path
        .split(['/', '\\'])
        .filter(|segment| !segment.is_empty())
        .collect();
    if segments
        .iter()
        .any(|segment| *segment == ".." || *segment == ".")
    {
        return Err(EngineError::FolderNotFound(path.to_owned()));
    }
    Ok(segments.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokens::MemoryTokenStore;
    use wiremock::matchers::{body_string_contains, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    struct Harness {
        server: MockServer,
        dir: tempfile::TempDir,
        tokens: Arc<MemoryTokenStore>,
    }

    impl Harness {
        async fn new() -> Self {
            Self {
                server: MockServer::start().await,
                dir: tempfile::tempdir().unwrap(),
                tokens: Arc::new(MemoryTokenStore::default()),
            }
        }

        fn service(&self) -> AccountService {
            let mut auth = AuthConfig::new("client");
            auth.authority =
                Url::parse(&format!("{}/consumers/oauth2/v2.0/", self.server.uri())).unwrap();
            let http = reqwest::Client::new();
            AccountService::new(
                OAuthClient::new(http.clone(), auth),
                GraphClient::with_base_url(
                    http,
                    Url::parse(&format!("{}/v1.0/", self.server.uri())).unwrap(),
                ),
                Arc::new(
                    ConfigStore::load(ConfigFile::new(self.dir.path().join("config.toml")))
                        .unwrap(),
                ),
                self.tokens.clone(),
            )
            .unwrap()
        }

        async fn mock_token(&self, grant: &str, response: ResponseTemplate) {
            Mock::given(method("POST"))
                .and(path("/consumers/oauth2/v2.0/token"))
                .and(body_string_contains(format!("grant_type={grant}")))
                .respond_with(response)
                .mount(&self.server)
                .await;
        }

        async fn mock_get(&self, route: &str, body: serde_json::Value) {
            Mock::given(method("GET"))
                .and(path(format!("/v1.0/{route}")))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .mount(&self.server)
                .await;
        }

        async fn mock_account(&self) {
            self.mock_token(
                "authorization_code",
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "access_token": "at", "refresh_token": "rt-1", "expires_in": 3600
                })),
            )
            .await;
            self.mock_get(
                "me",
                serde_json::json!({ "id": "u1", "displayName": "Davi", "userPrincipalName": "davi@outlook.com" }),
            )
            .await;
            self.mock_get(
                "me/drive",
                serde_json::json!({ "id": "d1", "quota": { "total": 1000, "used": 250, "remaining": 750 } }),
            )
            .await;
        }
    }

    /// Simula o navegador: segue o redirecionamento com o código.
    fn browser(url: &Url) -> io::Result<()> {
        let pairs: HashMap<_, _> = url.query_pairs().into_owned().collect();
        let target = format!(
            "{}/?code=code-1&state={}",
            pairs["redirect_uri"].replace("localhost", "127.0.0.1"),
            pairs["state"]
        );
        tokio::spawn(async move {
            let _ = reqwest::get(target).await;
        });
        Ok(())
    }

    #[tokio::test]
    async fn adding_an_account_saves_config_and_refresh_token() {
        let harness = Harness::new().await;
        harness.mock_account().await;
        let service = harness.service();

        let account = service
            .add_account(browser, Duration::from_secs(5))
            .await
            .unwrap();

        assert_eq!(account.email, "davi@outlook.com");
        assert_eq!(account.base_folder, "Acervo");
        assert!(matches!(account.status, AccountStatus::Ready));
        assert_eq!(account.quota.unwrap().used, 250);
        assert_eq!(harness.tokens.load("u1").unwrap().as_deref(), Some("rt-1"));
        let saved = ConfigFile::new(harness.dir.path().join("config.toml"))
            .load()
            .unwrap();
        assert_eq!(saved.accounts.len(), 1);
    }

    #[tokio::test]
    async fn adding_the_same_account_twice_keeps_one_record() {
        let harness = Harness::new().await;
        harness.mock_account().await;
        let service = harness.service();

        service
            .add_account(browser, Duration::from_secs(5))
            .await
            .unwrap();
        service
            .add_account(browser, Duration::from_secs(5))
            .await
            .unwrap();

        assert_eq!(service.records().len(), 1);
    }

    #[tokio::test]
    async fn listing_after_restart_refreshes_and_rotates_token() {
        let harness = Harness::new().await;
        harness.mock_account().await;
        harness
            .service()
            .add_account(browser, Duration::from_secs(5))
            .await
            .unwrap();
        harness
            .mock_token(
                "refresh_token",
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "access_token": "at-2", "refresh_token": "rt-2", "expires_in": 3600
                })),
            )
            .await;

        // Um serviço novo (app reiniciado) não tem access token em memória.
        let accounts = harness.service().list_accounts().await;

        assert_eq!(accounts.len(), 1);
        assert!(matches!(accounts[0].status, AccountStatus::Ready));
        assert_eq!(harness.tokens.load("u1").unwrap().as_deref(), Some("rt-2"));
    }

    #[tokio::test]
    async fn revoked_token_marks_account_as_needing_login() {
        let harness = Harness::new().await;
        harness.mock_account().await;
        harness
            .service()
            .add_account(browser, Duration::from_secs(5))
            .await
            .unwrap();
        harness
            .mock_token(
                "refresh_token",
                ResponseTemplate::new(400).set_body_json(serde_json::json!({
                    "error": "invalid_grant", "error_description": "expirado"
                })),
            )
            .await;

        let accounts = harness.service().list_accounts().await;

        assert!(matches!(accounts[0].status, AccountStatus::NeedsLogin));
    }

    #[tokio::test]
    async fn lists_base_folder_with_folders_first() {
        let harness = Harness::new().await;
        harness.mock_account().await;
        harness
            .mock_get(
                "me/drive/root:/Acervo/jogos:/children",
                serde_json::json!({ "value": [
                    { "id": "3", "name": "zelda.7z", "size": 30, "file": {} },
                    { "id": "1", "name": "snes", "size": 10, "folder": { "childCount": 2 } },
                    { "id": "2", "name": "Atari", "size": 20, "folder": { "childCount": 1 } }
                ]}),
            )
            .await;
        let service = harness.service();
        service
            .add_account(browser, Duration::from_secs(5))
            .await
            .unwrap();

        let listing = service.list_folder("u1", "/jogos/").await.unwrap();

        assert_eq!(listing.path, "jogos");
        let names: Vec<_> = listing
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(names, ["Atari", "snes", "zelda.7z"]);
        assert_eq!(listing.entries[0].child_count, Some(1));
    }

    #[tokio::test]
    async fn missing_base_folder_is_reported() {
        let harness = Harness::new().await;
        harness.mock_account().await;
        Mock::given(method("GET"))
            .and(path("/v1.0/me/drive/root:/Acervo:/children"))
            .respond_with(ResponseTemplate::new(404).set_body_json(serde_json::json!({
                "error": { "code": "itemNotFound", "message": "nope" }
            })))
            .mount(&harness.server)
            .await;
        let service = harness.service();
        service
            .add_account(browser, Duration::from_secs(5))
            .await
            .unwrap();

        let error = service.list_folder("u1", "").await.unwrap_err();

        assert_eq!(error.code(), "folder_not_found");
        assert_eq!(error.to_string(), "a pasta Acervo não existe nesta conta");
    }

    #[tokio::test]
    async fn removing_an_account_deletes_token_and_record() {
        let harness = Harness::new().await;
        harness.mock_account().await;
        let service = harness.service();
        service
            .add_account(browser, Duration::from_secs(5))
            .await
            .unwrap();

        service.remove_account("u1").await.unwrap();

        assert!(service.records().is_empty());
        assert!(harness.tokens.load("u1").unwrap().is_none());
        assert!(matches!(
            service.remove_account("u1").await,
            Err(EngineError::AccountNotFound)
        ));
    }

    #[tokio::test]
    async fn login_can_be_cancelled() {
        let harness = Harness::new().await;
        let service = Arc::new(harness.service());
        let running = service.clone();
        // Navegador que nunca volta.
        let task = tokio::spawn(async move {
            running
                .add_account(|_| Ok(()), Duration::from_secs(30))
                .await
        });
        tokio::time::sleep(Duration::from_millis(100)).await;

        service.cancel_login();

        assert!(matches!(
            task.await.unwrap(),
            Err(EngineError::LoginCancelled)
        ));
        // A vaga de login foi liberada.
        assert!(service.start_login().is_ok());
    }

    #[test]
    fn relative_paths_are_normalized_and_cannot_escape() {
        assert_eq!(normalize_relative("").unwrap(), "");
        assert_eq!(normalize_relative("\\jogos\\snes\\").unwrap(), "jogos/snes");
        assert!(normalize_relative("jogos/../../outra").is_err());
    }
}
