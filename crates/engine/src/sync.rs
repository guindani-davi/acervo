//! Sincronização do índice com o OneDrive: o delta da pasta-base de cada conta, em paralelo,
//! de tempos em tempos ou quando pedido.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use graph::{GraphClient, GraphError};
use tokio::sync::Notify;
use url::Url;

use crate::accounts::AccountService;
use crate::config::{AccountRecord, ConfigStore};
use crate::dto::{SyncState, SyncStatus};
use crate::error::{EngineError, Result};
use crate::index::{DeltaScope, Index};

/// Quem quer saber do andamento (a interface, pelo app).
pub trait SyncObserver: Send + Sync {
    /// A situação de uma conta mudou.
    fn status_changed(&self, status: &SyncStatus);
    /// O conteúdo do índice mudou (vale recarregar as telas).
    fn library_changed(&self);
    /// Downloads da pasta do Acervo começaram, avançaram ou terminaram.
    fn activity_changed(&self) {}
    /// A pasta do Acervo conectou, desconectou ou falhou.
    fn mount_changed(&self, _status: &crate::dto::MountStatus) {}
    /// O uso do cache local mudou (download, limite, fixar/liberar).
    fn cache_changed(&self, _status: &crate::dto::CacheStatus) {}
    /// A fila da escrita andou (envio, exclusão esperando confirmação, problema).
    fn write_changed(&self, _status: &crate::dto::WriteStatus) {}
}

/// Observador que não faz nada (CLI e testes).
pub struct NoObserver;

impl SyncObserver for NoObserver {
    fn status_changed(&self, _status: &SyncStatus) {}
    fn library_changed(&self) {}
}

/// Avisa o andamento a cada tantos itens, para não inundar a interface.
const PROGRESS_EVERY: u64 = 1_000;

pub struct SyncService {
    accounts: Arc<AccountService>,
    config: Arc<ConfigStore>,
    index: Arc<Index>,
    observer: Arc<dyn SyncObserver>,
    statuses: Mutex<HashMap<String, SyncState>>,
    running: Mutex<HashSet<String>>,
    wake: Notify,
    /// Pausado pela bandeja: o índice para de buscar mudanças.
    paused: std::sync::atomic::AtomicBool,
}

/// Resultado de uma conta, para decidir o estado final.
enum Outcome {
    Done,
    BaseMissing,
}

impl SyncService {
    pub fn new(
        accounts: Arc<AccountService>,
        config: Arc<ConfigStore>,
        index: Arc<Index>,
        observer: Arc<dyn SyncObserver>,
    ) -> Self {
        Self {
            accounts,
            config,
            index,
            observer,
            statuses: Mutex::new(HashMap::new()),
            running: Mutex::new(HashSet::new()),
            wake: Notify::new(),
            paused: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// Roda para sempre: sincroniza tudo, espera o intervalo da configuração (ou um pedido de
    /// [`Self::request_sync`]) e repete.
    pub async fn run(self: Arc<Self>) {
        loop {
            if !self.is_paused() {
                self.sync_all().await;
            }
            let minutes = self.config.get().sync_interval_minutes();
            tokio::select! {
                () = tokio::time::sleep(Duration::from_secs(u64::from(minutes) * 60)) => {}
                () = self.wake.notified() => {}
            }
        }
    }

    /// Pausa ou retoma a busca de mudanças. Retomar já sincroniza.
    pub fn set_paused(&self, paused: bool) {
        self.paused
            .store(paused, std::sync::atomic::Ordering::Relaxed);
        if !paused {
            self.request_sync();
        }
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Pede uma sincronização agora (o laço de [`Self::run`] acorda).
    pub fn request_sync(&self) {
        self.wake.notify_one();
    }

    /// Todas as contas, em paralelo. Uma conta que já está sincronizando é pulada.
    pub async fn sync_all(&self) {
        let records = self.accounts.records();
        futures::future::join_all(records.iter().map(|record| self.sync_account(record))).await;
    }

    /// A situação de cada conta, na ordem das contas.
    pub fn statuses(&self) -> Vec<SyncStatus> {
        self.accounts
            .records()
            .iter()
            .map(|record| self.status_of(record))
            .collect()
    }

    /// Tira a conta do índice (ao desconectar).
    pub fn forget_account(&self, account_id: &str) -> Result<()> {
        self.statuses.lock().expect("lock").remove(account_id);
        self.index.remove_account(account_id)?;
        self.observer.library_changed();
        Ok(())
    }

    pub async fn sync_account(&self, record: &AccountRecord) {
        if !self.running.lock().expect("lock").insert(record.id.clone()) {
            return;
        }
        self.set_state(record, SyncState::Syncing { items_seen: 0 });
        let state = match self.run_delta(record).await {
            Ok(Outcome::Done) => SyncState::Idle,
            Ok(Outcome::BaseMissing) => SyncState::BaseMissing,
            Err(EngineError::NeedsLogin) => SyncState::NeedsLogin,
            Err(error) => {
                tracing::warn!(account = %record.email, %error, "sincronização falhou");
                SyncState::Error {
                    message: error.to_string(),
                }
            }
        };
        self.running.lock().expect("lock").remove(&record.id);
        self.set_state(record, state);
    }

    async fn run_delta(&self, record: &AccountRecord) -> Result<Outcome> {
        let graph = self.accounts.graph().clone();
        let token = self.accounts.access_token(&record.id).await?;
        let base = match graph.item_by_path(&token, &record.base_folder).await {
            Ok(base) => base,
            Err(GraphError::NotFound(_)) => {
                // Sem pasta-base, nada desta conta entra no acervo.
                self.blocking({
                    let id = record.id.clone();
                    move |index| index.remove_account(&id)
                })
                .await?;
                self.observer.library_changed();
                return Ok(Outcome::BaseMissing);
            }
            Err(error) => return Err(error.into()),
        };

        let mut state = self.index.sync_state(&record.id)?;
        if state
            .as_ref()
            .and_then(|state| state.base_item_id.as_deref())
            != Some(base.id.as_str())
        {
            // Primeira vez, ou a pasta-base foi recriada: começa do zero.
            self.index
                .reset_account(&record.id, &base.id, DeltaScope::Folder)?;
            state = self.index.sync_state(&record.id)?;
        }
        let state = state.expect("estado criado acima");
        let mut scope = state.scope;
        let mut url = match state
            .pending_link
            .clone()
            .or_else(|| state.delta_link.clone())
        {
            Some(link) => parse_link(&link)?,
            None => start_url(&graph, scope, &base.id),
        };
        let mut fresh_start = state.delta_link.is_none();
        let mut resynced = false;
        let mut changed = 0usize;
        let mut seen = 0u64;

        loop {
            let token = self.accounts.access_token(&record.id).await?;
            let page = match graph.delta_page(&token, &url).await {
                Ok(page) => page,
                Err(GraphError::ResyncRequired) if !resynced => {
                    resynced = true;
                    self.index.reset_account(&record.id, &base.id, scope)?;
                    url = start_url(&graph, scope, &base.id);
                    fresh_start = true;
                    continue;
                }
                Err(GraphError::Api { status, .. })
                    if fresh_start
                        && seen == 0
                        && scope == DeltaScope::Folder
                        && matches!(status, 400 | 403 | 501) =>
                {
                    // A conta não aceitou delta de pasta: usa o do OneDrive inteiro.
                    tracing::info!(account = %record.email, status, "delta de pasta recusado; usando o do OneDrive inteiro");
                    scope = DeltaScope::Drive;
                    self.index.reset_account(&record.id, &base.id, scope)?;
                    url = start_url(&graph, scope, &base.id);
                    continue;
                }
                Err(error) => return Err(error.into()),
            };

            let count = page.value.len();
            seen += count as u64;
            changed += self
                .blocking({
                    let id = record.id.clone();
                    let items = page.value;
                    move |index| index.apply(&id, &items)
                })
                .await?;
            if seen / PROGRESS_EVERY != (seen - count as u64) / PROGRESS_EVERY {
                self.set_state(record, SyncState::Syncing { items_seen: seen });
            }

            if let Some(next) = page.next_link {
                self.index.save_pending(&record.id, &next)?;
                url = parse_link(&next)?;
                continue;
            }
            if changed > 0 {
                self.blocking({
                    let id = record.id.clone();
                    let base_id = base.id.clone();
                    move |index| index.rebuild_paths(&id, &base_id)
                })
                .await?;
                self.observer.library_changed();
            }
            let delta_link = page.delta_link.ok_or_else(|| {
                EngineError::Graph(GraphError::Login("o delta terminou sem link".into()))
            })?;
            self.index.save_completed(&record.id, &delta_link, now())?;
            return Ok(Outcome::Done);
        }
    }

    /// Roda uma operação pesada do índice fora das threads do runtime assíncrono.
    async fn blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Index) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let index = self.index.clone();
        tokio::task::spawn_blocking(move || work(&index))
            .await
            .map_err(|error| EngineError::Index(error.to_string()))?
    }

    fn set_state(&self, record: &AccountRecord, state: SyncState) {
        self.statuses
            .lock()
            .expect("lock")
            .insert(record.id.clone(), state);
        self.observer.status_changed(&self.status_of(record));
    }

    fn status_of(&self, record: &AccountRecord) -> SyncStatus {
        let state = self
            .statuses
            .lock()
            .expect("lock")
            .get(&record.id)
            .cloned()
            .unwrap_or(SyncState::Idle);
        let last_sync_at = self
            .index
            .sync_state(&record.id)
            .ok()
            .flatten()
            .and_then(|state| state.last_sync_at)
            .map(|seconds| seconds * 1000);
        SyncStatus {
            account_id: record.id.clone(),
            email: record.email.clone(),
            state,
            last_sync_at,
        }
    }
}

fn start_url(graph: &GraphClient, scope: DeltaScope, base_id: &str) -> Url {
    match scope {
        DeltaScope::Folder => graph.delta_start(Some(base_id)),
        DeltaScope::Drive => graph.delta_start(None),
    }
}

fn parse_link(link: &str) -> Result<Url> {
    Url::parse(link).map_err(|error| EngineError::Index(format!("link do delta inválido: {error}")))
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ConfigFile;
    use crate::library::Library;
    use crate::tokens::{MemoryTokenStore, TokenStore};
    use graph::{AuthConfig, OAuthClient};
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[derive(Default)]
    struct Recorder {
        states: Mutex<Vec<SyncState>>,
        library_changes: Mutex<u32>,
    }

    impl SyncObserver for Recorder {
        fn status_changed(&self, status: &SyncStatus) {
            self.states.lock().unwrap().push(status.state.clone());
        }
        fn library_changed(&self) {
            *self.library_changes.lock().unwrap() += 1;
        }
    }

    struct Harness {
        server: MockServer,
        _dir: tempfile::TempDir,
        sync: SyncService,
        library: Library,
        recorder: Arc<Recorder>,
    }

    async fn harness() -> Harness {
        let server = MockServer::start().await;
        let dir = tempfile::tempdir().unwrap();
        let config =
            Arc::new(ConfigStore::load(ConfigFile::new(dir.path().join("c.toml"))).unwrap());
        config
            .update(|config| {
                config.accounts.push(AccountRecord {
                    id: "u1".into(),
                    email: "a@x".into(),
                    display_name: None,
                    base_folder: "Acervo".into(),
                });
                Ok(())
            })
            .unwrap();
        let tokens = Arc::new(MemoryTokenStore::default());
        tokens.save("u1", "rt").unwrap();
        let mut auth = AuthConfig::new("client");
        auth.authority = Url::parse(&format!("{}/consumers/oauth2/v2.0/", server.uri())).unwrap();
        let http = reqwest::Client::new();
        let accounts = Arc::new(
            AccountService::new(
                OAuthClient::new(http.clone(), auth),
                GraphClient::with_base_url(
                    http,
                    Url::parse(&format!("{}/v1.0/", server.uri())).unwrap(),
                ),
                config.clone(),
                tokens,
            )
            .unwrap(),
        );
        Mock::given(method("POST"))
            .and(path("/consumers/oauth2/v2.0/token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "access_token": "at", "refresh_token": "rt", "expires_in": 3600
            })))
            .mount(&server)
            .await;
        let index = Arc::new(Index::open_in_memory().unwrap());
        let recorder = Arc::new(Recorder::default());
        Harness {
            sync: SyncService::new(accounts, config.clone(), index.clone(), recorder.clone()),
            library: Library::new(index, config),
            recorder,
            server,
            _dir: dir,
        }
    }

    impl Harness {
        fn link(&self, token: &str) -> String {
            format!("{}/v1.0/delta-next?token={token}", self.server.uri())
        }

        async fn mock_base(&self, id: &str) {
            Mock::given(method("GET"))
                .and(path("/v1.0/me/drive/root:/Acervo:"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "id": id, "name": "Acervo", "folder": {}
                })))
                .mount(&self.server)
                .await;
        }

        async fn mock_delta(
            &self,
            route: &str,
            token: Option<&str>,
            status: u16,
            body: serde_json::Value,
        ) {
            let mut mock = Mock::given(method("GET")).and(path(format!("/v1.0/{route}")));
            if let Some(token) = token {
                mock = mock.and(query_param("token", token));
            }
            mock.respond_with(ResponseTemplate::new(status).set_body_json(body))
                .up_to_n_times(1)
                .mount(&self.server)
                .await;
        }

        fn record(&self) -> AccountRecord {
            self.sync.accounts.records().remove(0)
        }

        fn root_names(&self) -> Vec<String> {
            self.library
                .list("")
                .unwrap()
                .entries
                .into_iter()
                .map(|entry| entry.path)
                .collect()
        }
    }

    fn folder(id: &str, parent: &str, name: &str) -> serde_json::Value {
        serde_json::json!({ "id": id, "name": name, "folder": {}, "parentReference": { "id": parent } })
    }

    fn file(id: &str, parent: &str, name: &str) -> serde_json::Value {
        serde_json::json!({ "id": id, "name": name, "size": 5, "file": {}, "parentReference": { "id": parent } })
    }

    #[tokio::test]
    async fn first_sync_reads_all_pages_then_incremental_applies_changes() {
        let h = harness().await;
        h.mock_base("b0").await;
        h.mock_delta(
            "me/drive/items/b0/delta",
            None,
            200,
            serde_json::json!({
                "value": [folder("b0", "root", "Acervo"), folder("j", "b0", "jogos")],
                "@odata.nextLink": h.link("p2")
            }),
        )
        .await;
        h.mock_delta(
            "delta-next",
            Some("p2"),
            200,
            serde_json::json!({ "value": [file("z", "j", "zelda.7z")], "@odata.deltaLink": h.link("d1") }),
        )
        .await;

        h.sync.sync_account(&h.record()).await;

        assert_eq!(h.root_names(), ["jogos"]);
        assert_eq!(h.library.list("jogos").unwrap().entries[0].name, "zelda.7z");
        let status = &h.sync.statuses()[0];
        assert_eq!(status.state, SyncState::Idle);
        assert!(status.last_sync_at.is_some());

        // Incremental: a pasta foi renomeada e chegou um filme.
        h.mock_delta(
            "delta-next",
            Some("d1"),
            200,
            serde_json::json!({
                "value": [folder("j", "b0", "games"), folder("f", "b0", "filmes")],
                "@odata.deltaLink": h.link("d2")
            }),
        )
        .await;
        h.sync.sync_account(&h.record()).await;

        assert_eq!(h.root_names(), ["filmes", "games"]);
        assert_eq!(h.library.list("games").unwrap().entries.len(), 1);
        assert_eq!(*h.recorder.library_changes.lock().unwrap(), 2);
    }

    #[tokio::test]
    async fn expired_delta_link_restarts_from_scratch() {
        let h = harness().await;
        h.mock_base("b0").await;
        h.mock_delta(
            "me/drive/items/b0/delta",
            None,
            200,
            serde_json::json!({ "value": [folder("j", "b0", "jogos")], "@odata.deltaLink": h.link("d1") }),
        )
        .await;
        h.sync.sync_account(&h.record()).await;

        h.mock_delta(
            "delta-next",
            Some("d1"),
            410,
            serde_json::json!({ "error": { "code": "resyncRequired" } }),
        )
        .await;
        h.mock_delta(
            "me/drive/items/b0/delta",
            None,
            200,
            serde_json::json!({ "value": [folder("l", "b0", "livros")], "@odata.deltaLink": h.link("d2") }),
        )
        .await;
        h.sync.sync_account(&h.record()).await;

        assert_eq!(h.root_names(), ["livros"]);
    }

    #[tokio::test]
    async fn falls_back_to_drive_delta_when_folder_delta_is_refused() {
        let h = harness().await;
        h.mock_base("b0").await;
        h.mock_delta(
            "me/drive/items/b0/delta",
            None,
            400,
            serde_json::json!({ "error": { "code": "invalidRequest", "message": "no" } }),
        )
        .await;
        h.mock_delta(
            "me/drive/root/delta",
            None,
            200,
            serde_json::json!({
                "value": [
                    folder("b0", "root", "Acervo"),
                    folder("x", "root", "Josiane"),
                    folder("j", "b0", "jogos")
                ],
                "@odata.deltaLink": h.link("d1")
            }),
        )
        .await;

        h.sync.sync_account(&h.record()).await;

        assert_eq!(h.root_names(), ["jogos"]);
    }

    #[tokio::test]
    async fn missing_base_folder_is_reported() {
        let h = harness().await;
        Mock::given(method("GET"))
            .and(path("/v1.0/me/drive/root:/Acervo:"))
            .respond_with(ResponseTemplate::new(404).set_body_json(serde_json::json!({
                "error": { "code": "itemNotFound", "message": "x" }
            })))
            .mount(&h.server)
            .await;

        h.sync.sync_account(&h.record()).await;

        assert_eq!(h.sync.statuses()[0].state, SyncState::BaseMissing);
        let states = h.recorder.states.lock().unwrap().clone();
        assert_eq!(states.first(), Some(&SyncState::Syncing { items_seen: 0 }));
    }
}
