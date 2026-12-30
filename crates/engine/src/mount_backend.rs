//! O [`mount::Backend`] do Acervo: as pastas vêm do índice e o conteúdo vem do OneDrive, só no
//! trecho que o programa lê.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use graph::GraphError;
use mount::{Backend, BackendError, Entry, ReadRequest};
use tokio::runtime::Handle;
use url::Url;

use crate::accounts::AccountService;
use crate::activity::{ActivityLog, NewTransfer};
use crate::cache::CacheService;
use crate::config::ConfigStore;
use crate::error::EngineError;
use crate::index::{Index, key};
use crate::plan::AccountGate;

/// Quanto tempo um link de download é reaproveitado (a Microsoft dá cerca de uma hora).
const LINK_TTL: Duration = Duration::from_secs(30 * 60);

/// Acima disto (o arquivo inteiro ao fixar, por exemplo), o trecho vem em várias conexões: o
/// OneDrive limita a velocidade de cada uma. A leitura antecipada nunca passa disto.
const PARALLEL_FROM: u64 = 64 << 20;
/// Pedaço de cada conexão e quantas ao mesmo tempo. Os pedaços chegam fora de ordem e são
/// entregues em ordem, então ficam na memória no máximo `STREAMS + 1` pedaços.
const SEGMENT: u64 = 16 << 20;
const STREAMS: usize = 4;

/// Prefixos da identidade de arquivo guardada no placeholder. A `f2` também guarda a versão da
/// nuvem (data de alteração) em que o placeholder foi criado, para a escrita perceber quando o
/// arquivo mudou nos dois lados. Placeholders antigos (`f1`) continuam valendo.
const FILE_BLOB_V1: &[u8] = b"acervo-f1:";
const FILE_BLOB: &[u8] = b"acervo-f2:";

/// Identificador das pastas no Windows. Elas não baixam nada, mas o Windows recusa ("operação de
/// nuvem inválida") pastas criadas sem identificador.
pub const FOLDER_BLOB: &[u8] = b"acervo-d1";

/// Identidade de um arquivo do OneDrive dentro do placeholder, com a data de alteração da nuvem
/// (segundos desde 1970) quando conhecida.
pub fn encode_blob(account_id: &str, item_id: &str, modified: Option<i64>) -> Vec<u8> {
    let mut blob = FILE_BLOB.to_vec();
    blob.extend_from_slice(account_id.as_bytes());
    blob.push(0);
    blob.extend_from_slice(item_id.as_bytes());
    blob.push(0);
    if let Some(modified) = modified {
        blob.extend_from_slice(modified.to_string().as_bytes());
    }
    blob
}

/// A identidade completa: conta, item e a versão da nuvem (só no formato `f2`).
pub fn decode_blob_full(blob: &[u8]) -> Option<(String, String, Option<i64>)> {
    let (rest, v2) = match blob.strip_prefix(FILE_BLOB) {
        Some(rest) => (rest, true),
        None => (blob.strip_prefix(FILE_BLOB_V1)?, false),
    };
    let mut parts = rest.split(|&byte| byte == 0);
    let account = std::str::from_utf8(parts.next()?).ok()?;
    let item = std::str::from_utf8(parts.next()?).ok()?;
    let modified = if v2 {
        parts
            .next()
            .and_then(|text| std::str::from_utf8(text).ok()?.parse().ok())
    } else {
        None
    };
    if account.is_empty() || item.is_empty() {
        return None;
    }
    Some((account.to_owned(), item.to_owned(), modified))
}

pub fn decode_blob(blob: &[u8]) -> Option<(String, String)> {
    decode_blob_full(blob).map(|(account, item, _)| (account, item))
}

/// Quais contas conectadas estão prontas, segundo o índice.
pub fn account_gate(config: &ConfigStore, index: &Index) -> AccountGate {
    let accounts: Vec<String> = config
        .get()
        .accounts
        .into_iter()
        .map(|record| record.id)
        .collect();
    let phases = index.phases().unwrap_or_else(|error| {
        tracing::warn!(%error, "fase das contas não lida; nenhuma conta conta como pronta");
        HashMap::new()
    });
    AccountGate::new(accounts.iter().map(String::as_str), &phases)
}

/// Os dois blobs apontam para o mesmo item da nuvem (a versão guardada não conta).
pub fn same_item(a: &[u8], b: &[u8]) -> bool {
    match (decode_blob(a), decode_blob(b)) {
        (Some(a), Some(b)) => a == b,
        _ => a == b,
    }
}

/// Recebe cada pedaço baixado e o total recebido até ali.
type OnBytes<'a> = dyn FnMut(&[u8], u64) -> Result<(), BackendError> + 'a;

/// Por que um download em várias conexões parou.
enum Parallel {
    /// O link venceu: pedir outro e recomeçar.
    Expired,
    Failed(BackendError),
}

struct Link {
    url: Url,
    size: u64,
    fetched: Instant,
}

pub struct LibraryBackend {
    index: Arc<Index>,
    config: Arc<ConfigStore>,
    accounts: Arc<AccountService>,
    activity: Arc<ActivityLog>,
    /// Registra o uso de cada arquivo baixado (limite do cache).
    cache: Option<Arc<CacheService>>,
    /// Leva para a nuvem o que muda na pasta (fase 4). Sem ele, a pasta é só leitura.
    writer: Option<Arc<crate::writer::WriteService>>,
    runtime: Handle,
    links: Mutex<HashMap<(String, String), Link>>,
}

impl LibraryBackend {
    /// Primeiro download de uma versão: grava como o arquivo estava, para saber depois se um
    /// programa o alterou (mesmo trocando o arquivo inteiro, o que tira o placeholder).
    fn note_downloaded(&self, request: &ReadRequest, account_id: &str, item_id: &str) {
        let Some((_, _, base)) = decode_blob_full(&request.blob) else {
            return;
        };
        // O hash do índice só vale se o índice estiver na mesma versão do placeholder.
        let quick_xor = self
            .index
            .item(account_id, item_id)
            .ok()
            .flatten()
            .filter(|item| item.modified_at.as_deref().and_then(parse_rfc3339) == base)
            .and_then(|item| item.quick_xor);
        let row = crate::index::SyncedFile {
            path: request.path.clone(),
            account_id: account_id.to_owned(),
            item_id: item_id.to_owned(),
            size: request.file_size,
            // O placeholder tem a data da nuvem.
            local_mtime: base,
            cloud_mtime: base,
            ctag: None,
            quick_xor,
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs() as i64);
        if let Err(error) = self.index.note_downloaded(&row, now) {
            tracing::debug!(arquivo = %request.path, %error, "não foi possível gravar o download no registro");
        }
    }

    pub fn new(
        index: Arc<Index>,
        config: Arc<ConfigStore>,
        accounts: Arc<AccountService>,
        activity: Arc<ActivityLog>,
        runtime: Handle,
    ) -> Self {
        Self {
            index,
            config,
            accounts,
            activity,
            cache: None,
            writer: None,
            runtime,
            links: Mutex::new(HashMap::new()),
        }
    }

    pub fn with_cache(mut self, cache: Arc<CacheService>) -> Self {
        self.cache = Some(cache);
        self
    }

    pub fn with_writer(mut self, writer: Arc<crate::writer::WriteService>) -> Self {
        self.writer = Some(writer);
        self
    }

    /// Quais contas estão prontas agora ([`AccountGate`]). Se o índice falhar, nenhuma conta
    /// conectada conta como pronta: a passada da nuvem não mexe em nada.
    pub fn account_gate(&self) -> AccountGate {
        account_gate(&self.config, &self.index)
    }

    /// O caminho é destino de um renomear que ainda não chegou à nuvem.
    pub fn protects(&self, path: &str) -> bool {
        self.writer
            .as_ref()
            .is_some_and(|writer| writer.protects(path))
    }

    async fn link(
        &self,
        account: &str,
        item: &str,
        fresh: bool,
    ) -> Result<(Url, u64), BackendError> {
        let cache_key = (account.to_owned(), item.to_owned());
        if !fresh {
            let links = self.links.lock().expect("lock");
            if let Some(link) = links
                .get(&cache_key)
                .filter(|link| link.fetched.elapsed() < LINK_TTL)
            {
                return Ok((link.url.clone(), link.size));
            }
        }
        let token = self
            .accounts
            .access_token(account)
            .await
            .map_err(engine_error)?;
        let (url, size) = self
            .accounts
            .graph()
            .download_url(&token, item)
            .await
            .map_err(graph_error)?;
        self.links.lock().expect("lock").insert(
            cache_key,
            Link {
                url: url.clone(),
                size,
                fetched: Instant::now(),
            },
        );
        Ok((url, size))
    }

    /// O trecho em pedaços de [`SEGMENT`], [`STREAMS`] de cada vez, entregues em ordem. Devolve
    /// quantos bytes entregou (menos que o pedido quando o programa fechou o arquivo).
    async fn download_parallel(
        &self,
        url: &Url,
        request: &ReadRequest,
        on_bytes: &mut OnBytes<'_>,
    ) -> Result<u64, Parallel> {
        use futures::StreamExt;
        let graph = self.accounts.graph();
        let range = request.range.clone();
        let pieces = (range.start..range.end)
            .step_by(SEGMENT as usize)
            .map(|start| start..(start + SEGMENT).min(range.end));
        let mut stream = futures::stream::iter(pieces)
            .map(|piece| async move {
                let wanted = piece.end - piece.start;
                let response = match graph.download_range(url, piece).await {
                    Ok(response) => response,
                    Err(GraphError::DownloadExpired) => return Err(Parallel::Expired),
                    Err(error) => return Err(Parallel::Failed(graph_error(error))),
                };
                let body = response
                    .bytes()
                    .await
                    .map_err(|error| Parallel::Failed(BackendError::Network(error.to_string())))?;
                if (body.len() as u64) < wanted {
                    return Err(Parallel::Failed(BackendError::Network(
                        "a conexão caiu no meio do download".into(),
                    )));
                }
                Ok(body.slice(..wanted as usize))
            })
            .buffered(STREAMS);
        let mut received = 0u64;
        while let Some(piece) = stream.next().await {
            let piece = piece?;
            received += piece.len() as u64;
            match on_bytes(&piece, received) {
                // O programa fechou o arquivo: o resto não interessa mais.
                Err(BackendError::Cancelled) => return Ok(received - piece.len() as u64),
                other => other.map_err(Parallel::Failed)?,
            }
        }
        Ok(received)
    }

    async fn download(
        &self,
        account: &str,
        item: &str,
        request: &ReadRequest,
        on_bytes: &mut OnBytes<'_>,
    ) -> Result<(), BackendError> {
        let expected = request.range.end - request.range.start;
        if expected == 0 {
            return Ok(());
        }
        let started = Instant::now();
        for attempt in 0..2 {
            let (url, size) = self.link(account, item, attempt > 0).await?;
            let link_ms = started.elapsed().as_millis();
            if size != request.file_size {
                // O arquivo mudou desde que o placeholder foi criado.
                return Err(BackendError::Changed);
            }
            if expected > PARALLEL_FROM {
                match self.download_parallel(&url, request, on_bytes).await {
                    Err(Parallel::Expired) if attempt == 0 => continue,
                    Err(Parallel::Expired) => break,
                    Err(Parallel::Failed(error)) => return Err(error),
                    Ok(received) => {
                        let cancelled = received < expected;
                        tracing::info!(
                            arquivo = %request.path,
                            processo = request.process.as_deref().unwrap_or("?"),
                            inicio = request.range.start,
                            bytes = received,
                            conexoes = STREAMS,
                            link_ms,
                            total_ms = started.elapsed().as_millis(),
                            "{}",
                            if cancelled {
                                "trecho interrompido (arquivo fechado)"
                            } else {
                                "trecho baixado"
                            }
                        );
                        return if cancelled {
                            Err(BackendError::Cancelled)
                        } else {
                            Ok(())
                        };
                    }
                }
            }
            let mut response = match self
                .accounts
                .graph()
                .download_range(&url, request.range.clone())
                .await
            {
                Ok(response) => response,
                Err(GraphError::DownloadExpired) if attempt == 0 => continue,
                Err(error) => return Err(graph_error(error)),
            };
            let first_byte_ms = started.elapsed().as_millis();
            let mut received = 0u64;
            let mut cancelled = false;
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|error| BackendError::Network(error.to_string()))?
            {
                let take = chunk.len().min((expected - received) as usize);
                received += take as u64;
                match on_bytes(&chunk[..take], received) {
                    // Normal na hidratação progressiva: o programa já leu o que queria e fechou o
                    // arquivo, e o Windows dispensa o resto do pedido.
                    Err(BackendError::Cancelled) => {
                        cancelled = true;
                        break;
                    }
                    other => other?,
                }
                if received == expected {
                    break;
                }
            }
            if !cancelled && received < expected {
                return Err(BackendError::Network(
                    "a conexão caiu no meio do download".into(),
                ));
            }
            tracing::info!(
                arquivo = %request.path,
                processo = request.process.as_deref().unwrap_or("?"),
                inicio = request.range.start,
                bytes = received,
                pedido = request.required.end - request.required.start,
                link_ms,
                primeiro_byte_ms = first_byte_ms,
                total_ms = started.elapsed().as_millis(),
                "{}",
                if cancelled {
                    "trecho interrompido (arquivo fechado)"
                } else {
                    "trecho baixado"
                }
            );
            return if cancelled {
                Err(BackendError::Cancelled)
            } else {
                Ok(())
            };
        }
        Err(BackendError::Network(
            "o link de download venceu duas vezes".into(),
        ))
    }
}

impl Backend for LibraryBackend {
    fn list(&self, dir: &str) -> Result<Vec<Entry>, BackendError> {
        let known: Vec<String> = self
            .config
            .get()
            .accounts
            .into_iter()
            .map(|record| record.id)
            .collect();
        // O Windows guarda a resposta de cada pasta. Enquanto o índice não tem nada que preste
        // (nenhuma conta terminou a primeira listagem), a listagem falha: o Explorer mostra um
        // erro e pergunta de novo depois, em vez de guardar a pasta como vazia. Uma conta ainda
        // na primeira listagem fica de fora; quando ela termina, as pastas abertas são
        // reativadas e os itens dela aparecem. Nas outras fases (ressincronizando, sem
        // pasta-base), o índice tem a última versão conhecida e continua valendo.
        let phases = self
            .index
            .phases()
            .map_err(|error| BackendError::Other(error.to_string()))?;
        let known: Vec<String> = known
            .into_iter()
            .filter(|id| phases.get(id).is_some_and(|phase| phase.listable()))
            .collect();
        if known.is_empty() {
            return Err(BackendError::Network(if phases.is_empty() {
                "nenhuma conta sincronizada ainda; conecte as contas no Acervo".into()
            } else {
                "o índice ainda está sendo montado; tente de novo em alguns minutos".into()
            }));
        }
        let rows = self
            .index
            .children(dir)
            .map_err(|error| BackendError::Other(error.to_string()))?;
        let mut rows: Vec<_> = rows
            .into_iter()
            .filter_map(|row| Some((known.iter().position(|id| *id == row.account_id)?, row)))
            .collect();
        // Na ordem das contas: num nome repetido entre contas, vale o da primeira.
        rows.sort_by_key(|(order, _)| *order);

        let mut seen = std::collections::HashSet::new();
        let mut entries = Vec::new();
        for (_, row) in rows {
            // Apagado ou renomeado no computador, esperando a nuvem: não volta para a pasta.
            if self
                .writer
                .as_ref()
                .is_some_and(|writer| writer.hides(&row.path))
            {
                continue;
            }
            if !seen.insert(key(&row.name)) {
                if !row.is_folder {
                    tracing::warn!(caminho = %row.path, conta = %row.account_id, "arquivo repetido entre contas; fica o da primeira conta");
                }
                continue;
            }
            entries.push(Entry {
                is_folder: row.is_folder,
                size: if row.is_folder { 0 } else { row.size },
                modified_unix: row.modified_at.as_deref().and_then(parse_rfc3339),
                blob: if row.is_folder {
                    FOLDER_BLOB.to_vec()
                } else {
                    encode_blob(
                        &row.account_id,
                        &row.id,
                        row.modified_at.as_deref().and_then(parse_rfc3339),
                    )
                },
                name: row.name,
            });
        }
        Ok(entries)
    }

    fn read(
        &self,
        request: &ReadRequest,
        write: &mut dyn FnMut(&[u8]) -> Result<(), BackendError>,
    ) -> Result<(), BackendError> {
        let (account, item) = decode_blob(&request.blob).ok_or(BackendError::NotFound)?;
        let id = self.activity.start(NewTransfer {
            direction: crate::dto::TransferDirection::Download,
            path: &request.path,
            account_id: &account,
            process: request.process.as_deref(),
            range: request.range.clone(),
            file_size: request.file_size,
        });
        let activity = self.activity.clone();
        let result = self.runtime.block_on(self.download(
            &account,
            &item,
            request,
            &mut |data, received| {
                write(data)?;
                activity.progress(id, received);
                Ok(())
            },
        ));
        // Cancelada não é erro: o programa fechou o arquivo antes do fim do pedido.
        let error = error_kind(&result).map(ToString::to_string);
        if error.is_none() {
            self.note_downloaded(request, &account, &item);
            if let Some(cache) = &self.cache {
                cache.record_download(&request.path);
            }
        }
        self.activity.finish(id, error);
        result
    }

    fn local_changed(&self, path: &str) {
        if let Some(writer) = &self.writer {
            writer.note_changed(path);
        }
    }

    fn delete_requested(
        &self,
        path: &str,
        is_folder: bool,
        blob: &[u8],
    ) -> Result<(), BackendError> {
        match &self.writer {
            Some(writer) => writer.request_delete(path, is_folder, blob),
            None => Err(BackendError::Refused(
                "a pasta do Acervo é só leitura".into(),
            )),
        }
    }

    fn rename_requested(
        &self,
        from: &str,
        to: &mount::RenameTarget,
        is_folder: bool,
        blob: &[u8],
    ) -> Result<(), BackendError> {
        match &self.writer {
            Some(writer) => writer.request_rename(from, to, is_folder, blob),
            None => Err(BackendError::Refused(
                "a pasta do Acervo é só leitura".into(),
            )),
        }
    }
}

/// `None` quando algo foi baixado (terminou ou foi interrompido ao fechar o arquivo).
fn error_kind(result: &Result<(), BackendError>) -> Option<&BackendError> {
    match result {
        Ok(()) | Err(BackendError::Cancelled) => None,
        Err(error) => Some(error),
    }
}

fn engine_error(error: EngineError) -> BackendError {
    match error {
        EngineError::NeedsLogin => BackendError::NeedsLogin,
        EngineError::Graph(error) => graph_error(error),
        other => BackendError::Other(other.to_string()),
    }
}

fn graph_error(error: GraphError) -> BackendError {
    match error {
        GraphError::NotFound(_) => BackendError::NotFound,
        GraphError::Network(error) => BackendError::Network(error.to_string()),
        GraphError::ReauthenticationRequired(_) => BackendError::NeedsLogin,
        other => BackendError::Other(other.to_string()),
    }
}

/// Segundos desde 1970 → `2026-11-20T18:30:00Z`.
pub fn format_rfc3339(unix: i64) -> String {
    let (days, seconds) = (unix.div_euclid(86_400), unix.rem_euclid(86_400));
    // Data a partir dos dias desde 1970 (algoritmo de Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        seconds / 3600,
        seconds % 3600 / 60,
        seconds % 60
    )
}

/// `2026-11-20T18:30:00Z` (ou com frações de segundo) → segundos desde 1970.
pub fn parse_rfc3339(text: &str) -> Option<i64> {
    let text = text.strip_suffix('Z')?;
    let (date, time) = text.split_once('T')?;
    let mut date = date.split('-').map(|part| part.parse::<i64>());
    let (year, month, day) = (date.next()?.ok()?, date.next()?.ok()?, date.next()?.ok()?);
    let time = time.split('.').next()?;
    let mut time = time.split(':').map(|part| part.parse::<i64>());
    let (hour, minute, second) = (time.next()?.ok()?, time.next()?.ok()?, time.next()?.ok()?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // Dias desde 1970 (algoritmo de Howard Hinnant).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hour * 3600 + minute * 60 + second)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AccountRecord, ConfigFile};
    use crate::index::DeltaScope;
    use crate::sync::NoObserver;
    use crate::tokens::{MemoryTokenStore, TokenStore};
    use graph::{AuthConfig, DriveItem, GraphClient, OAuthClient};
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn blob_round_trip() {
        let blob = encode_blob("conta1", "ABC!123", Some(1700000000));
        assert_eq!(
            decode_blob_full(&blob),
            Some(("conta1".into(), "ABC!123".into(), Some(1700000000)))
        );
        assert_eq!(
            decode_blob_full(&encode_blob("c", "i", None)),
            Some(("c".into(), "i".into(), None))
        );
        // Placeholders da fase 2 e 3.
        let old = b"acervo-f1:conta1\0ABC!123";
        assert_eq!(decode_blob(old), Some(("conta1".into(), "ABC!123".into())));
        assert!(same_item(old, &blob));
        assert!(!same_item(&blob, &encode_blob("conta1", "outro", None)));
        assert_eq!(decode_blob(b"outra coisa"), None);
        assert_eq!(decode_blob(FOLDER_BLOB), None);
    }

    #[test]
    fn parses_graph_dates() {
        assert_eq!(parse_rfc3339("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339("2026-11-20T18:30:00Z"), Some(1_795_199_400));
        assert_eq!(
            parse_rfc3339("2024-02-29T12:00:00.123Z"),
            Some(1_709_208_000)
        );
        assert_eq!(parse_rfc3339("2024-02-29"), None);
    }

    #[test]
    fn formats_dates_back() {
        assert_eq!(format_rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_rfc3339(1_795_199_400), "2026-11-20T18:30:00Z");
        assert_eq!(format_rfc3339(1_709_208_000), "2024-02-29T12:00:00Z");
        for unix in [-86_401, 951_782_400, 4_102_444_799, 1_767_225_599] {
            assert_eq!(parse_rfc3339(&format_rfc3339(unix)), Some(unix), "{unix}");
        }
    }

    struct Harness {
        server: MockServer,
        backend: Arc<LibraryBackend>,
        activity: Arc<ActivityLog>,
        _dir: tempfile::TempDir,
    }

    fn item(id: &str, parent: &str, name: &str, folder: bool, size: u64) -> DriveItem {
        let mut value = serde_json::json!({
            "id": id, "name": name, "size": size, "parentReference": { "id": parent },
            "lastModifiedDateTime": "2026-11-20T18:30:00Z"
        });
        value[if folder { "folder" } else { "file" }] = serde_json::json!({});
        serde_json::from_value(value).unwrap()
    }

    async fn harness() -> Harness {
        let server = MockServer::start().await;
        let dir = tempfile::tempdir().unwrap();
        let config =
            Arc::new(ConfigStore::load(ConfigFile::new(dir.path().join("c.toml"))).unwrap());
        config
            .update(|config| {
                for id in ["A", "B"] {
                    config.accounts.push(AccountRecord {
                        id: id.into(),
                        email: format!("{id}@x"),
                        display_name: None,
                        base_folder: "Acervo".into(),
                    });
                }
                Ok(())
            })
            .unwrap();
        let tokens = Arc::new(MemoryTokenStore::default());
        tokens.save("A", "rt").unwrap();
        tokens.save("B", "rt").unwrap();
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
        index
            .restart_account("A", "a0", DeltaScope::Folder)
            .unwrap();
        index
            .restart_account("B", "b0", DeltaScope::Folder)
            .unwrap();
        index
            .apply(
                "A",
                &[
                    item("a1", "a0", "jogos", true, 0),
                    item("a2", "a1", "Zelda.7z", false, 10),
                ],
            )
            .unwrap();
        index
            .apply(
                "B",
                &[
                    item("b1", "b0", "Jogos", true, 0),
                    item("b2", "b1", "zelda.7z", false, 99),
                    item("b3", "b1", "Metroid.7z", false, 20),
                ],
            )
            .unwrap();
        index.rebuild_paths("A", "a0").unwrap();
        index.rebuild_paths("B", "b0").unwrap();
        index.save_completed("A", "d", 1).unwrap();
        index.save_completed("B", "d", 1).unwrap();

        let activity = Arc::new(ActivityLog::new(Arc::new(NoObserver)));
        let backend = Arc::new(LibraryBackend::new(
            index,
            config,
            accounts,
            activity.clone(),
            Handle::current(),
        ));
        Harness {
            server,
            backend,
            activity,
            _dir: dir,
        }
    }

    impl Harness {
        async fn mock_link(&self, item: &str, size: u64, link: &str) {
            Mock::given(method("GET"))
                .and(path(format!("/v1.0/me/drive/items/{item}")))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "id": item, "size": size,
                    "@microsoft.graph.downloadUrl": format!("{}{link}", self.server.uri())
                })))
                .mount(&self.server)
                .await;
        }

        async fn read(&self, request: ReadRequest) -> (Result<(), BackendError>, Vec<u8>) {
            let backend = self.backend.clone();
            tokio::task::spawn_blocking(move || {
                let mut data = Vec::new();
                let result = backend.read(&request, &mut |chunk| {
                    data.extend_from_slice(chunk);
                    Ok(())
                });
                (result, data)
            })
            .await
            .unwrap()
        }
    }

    fn request(blob: Vec<u8>, size: u64, range: std::ops::Range<u64>) -> ReadRequest {
        ReadRequest {
            blob,
            path: "jogos/Metroid.7z".into(),
            file_size: size,
            required: range.clone(),
            range,
            process: Some("retroarch.exe".into()),
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn lists_merged_folder_with_first_account_winning() {
        let h = harness().await;
        let backend = h.backend.clone();
        let root = tokio::task::spawn_blocking(move || backend.list(""))
            .await
            .unwrap()
            .unwrap();
        let backend = h.backend.clone();
        let games = tokio::task::spawn_blocking(move || backend.list("jogos"))
            .await
            .unwrap()
            .unwrap();

        assert_eq!(root.len(), 1);
        assert!(root[0].is_folder && root[0].blob == FOLDER_BLOB);
        assert_eq!(decode_blob(&root[0].blob), None);
        let names: Vec<_> = games
            .iter()
            .map(|entry| (entry.name.as_str(), entry.size))
            .collect();
        assert_eq!(names, [("Zelda.7z", 10), ("Metroid.7z", 20)]);
        assert_eq!(decode_blob(&games[1].blob), Some(("B".into(), "b3".into())));
        assert_eq!(games[0].modified_unix, Some(1_795_199_400));
    }

    async fn list(h: &Harness, dir: &'static str) -> Result<Vec<Entry>, BackendError> {
        let backend = h.backend.clone();
        tokio::task::spawn_blocking(move || backend.list(dir))
            .await
            .unwrap()
    }

    fn names(entries: &[Entry]) -> Vec<&str> {
        entries.iter().map(|entry| entry.name.as_str()).collect()
    }

    /// Uma conta na primeira listagem fica de fora; as outras aparecem. Só sem nenhuma conta
    /// pronta a listagem falha (o Windows guardaria a pasta vazia).
    #[tokio::test(flavor = "multi_thread")]
    async fn listing_leaves_out_an_account_still_on_its_first_sync() {
        let h = harness().await;
        h.backend.index.remove_account("B").unwrap();
        h.backend
            .index
            .restart_account("B", "b0", DeltaScope::Folder)
            .unwrap();

        let games = list(&h, "jogos").await.unwrap();
        assert_eq!(names(&games), ["Zelda.7z"]);

        h.backend.index.remove_account("A").unwrap();
        h.backend
            .index
            .restart_account("A", "a0", DeltaScope::Folder)
            .unwrap();
        assert!(matches!(list(&h, "").await, Err(BackendError::Network(_))));
    }

    /// A7: ressincronizando ou sem a pasta-base, a conta continua na listagem com o que o
    /// índice já tinha.
    #[tokio::test(flavor = "multi_thread")]
    async fn listing_keeps_an_account_that_is_resyncing_or_without_base() {
        let h = harness().await;
        h.backend
            .index
            .restart_account("B", "b0", DeltaScope::Folder)
            .unwrap();
        assert_eq!(
            names(&list(&h, "jogos").await.unwrap()),
            ["Zelda.7z", "Metroid.7z"]
        );

        h.backend
            .index
            .set_phase("B", crate::index::AccountPhase::BaseMissing)
            .unwrap();
        assert_eq!(
            names(&list(&h, "jogos").await.unwrap()),
            ["Zelda.7z", "Metroid.7z"]
        );
        let gate = h.backend.account_gate();
        assert!(gate.ready("A") && !gate.ready("B"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn listing_waits_for_some_account_to_sync() {
        let h = harness().await;
        h.backend.index.remove_account("A").unwrap();
        h.backend.index.remove_account("B").unwrap();
        let backend = h.backend.clone();
        let result = tokio::task::spawn_blocking(move || backend.list(""))
            .await
            .unwrap();

        assert!(matches!(result, Err(BackendError::Network(_))));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn large_ranges_come_in_parallel_pieces_delivered_in_order() {
        let h = harness().await;
        let size = PARALLEL_FROM + 1024;
        h.mock_link("b3", size, "/dl/b3").await;
        let mut start = 0;
        let mut value = 1u8;
        while start < size {
            let end = (start + SEGMENT).min(size);
            Mock::given(method("GET"))
                .and(path("/dl/b3"))
                .and(header(
                    "range",
                    format!("bytes={start}-{}", end - 1).as_str(),
                ))
                .respond_with(
                    ResponseTemplate::new(206).set_body_bytes(vec![value; (end - start) as usize]),
                )
                .expect(1)
                .mount(&h.server)
                .await;
            start = end;
            value += 1;
        }

        let (result, data) = h
            .read(request(encode_blob("B", "b3", None), size, 0..size))
            .await;

        result.unwrap();
        assert_eq!(data.len() as u64, size);
        assert_eq!(data[0], 1);
        assert_eq!(data[SEGMENT as usize], 2);
        assert_eq!(data[(size - 1) as usize], 5);
        assert!(data.windows(2).all(|pair| pair[1] >= pair[0]));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn reads_only_the_requested_range_and_records_activity() {
        let h = harness().await;
        h.mock_link("b3", 20, "/dl/b3").await;
        Mock::given(method("GET"))
            .and(path("/dl/b3"))
            .and(header("range", "bytes=4-11"))
            .respond_with(ResponseTemplate::new(206).set_body_bytes(b"45678901".to_vec()))
            .expect(1)
            .mount(&h.server)
            .await;

        let (result, data) = h
            .read(request(encode_blob("B", "b3", None), 20, 4..12))
            .await;

        result.unwrap();
        assert_eq!(data, b"45678901");
        let (active, recent, processes, total) = h.activity.snapshot();
        assert!(active.is_empty());
        assert_eq!(recent[0].bytes_done, 8);
        assert_eq!(processes[0].name, "retroarch.exe");
        assert_eq!(total, 8);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn expired_link_is_fetched_again() {
        let h = harness().await;
        // Primeiro link vence; o segundo pedido de link devolve outro, que funciona.
        Mock::given(method("GET"))
            .and(path("/v1.0/me/drive/items/b3"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "b3", "size": 20, "@microsoft.graph.downloadUrl": format!("{}/dl/old", h.server.uri())
            })))
            .up_to_n_times(1)
            .mount(&h.server)
            .await;
        h.mock_link("b3", 20, "/dl/new").await;
        Mock::given(method("GET"))
            .and(path("/dl/old"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&h.server)
            .await;
        Mock::given(method("GET"))
            .and(path("/dl/new"))
            .respond_with(ResponseTemplate::new(206).set_body_bytes(b"0123".to_vec()))
            .mount(&h.server)
            .await;

        let (result, data) = h
            .read(request(encode_blob("B", "b3", None), 20, 0..4))
            .await;

        result.unwrap();
        assert_eq!(data, b"0123");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn changed_size_and_short_body_are_errors() {
        let h = harness().await;
        h.mock_link("b3", 25, "/dl/b3").await;
        let (result, _) = h
            .read(request(encode_blob("B", "b3", None), 20, 0..4))
            .await;
        assert!(matches!(result, Err(BackendError::Changed)));

        h.mock_link("a2", 10, "/dl/a2").await;
        Mock::given(method("GET"))
            .and(path("/dl/a2"))
            .respond_with(ResponseTemplate::new(206).set_body_bytes(b"01".to_vec()))
            .mount(&h.server)
            .await;
        let (result, _) = h
            .read(request(encode_blob("A", "a2", None), 10, 0..4))
            .await;
        assert!(matches!(result, Err(BackendError::Network(_))));
        assert!(h.activity.snapshot().1[0].error.is_some());
    }
}
