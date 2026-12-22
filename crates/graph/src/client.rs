//! Chamadas ao Microsoft Graph com o access token de uma conta.

use std::time::Duration;

use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use reqwest::{Response, StatusCode};
use serde::de::DeserializeOwned;
use url::Url;

use crate::error::{GraphError, Result};
use crate::models::{ApiErrorBody, Drive, DriveItem, Page, User};

pub const DEFAULT_BASE_URL: &str = "https://graph.microsoft.com/v1.0/";

/// Campos pedidos ao listar pastas (o resto não é usado e só pesaria na resposta).
const ITEM_FIELDS: &str = "id,name,size,folder,file,lastModifiedDateTime";

/// Tentativas em respostas 429/503/504 antes de desistir.
const MAX_ATTEMPTS: u32 = 4;

/// Caracteres escapados em cada segmento de caminho (`/` separa segmentos e fica de fora).
const SEGMENT: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'?')
    .add(b':')
    .add(b'<')
    .add(b'>')
    .add(b'`')
    .add(b'{')
    .add(b'}');

#[derive(Debug, Clone)]
pub struct GraphClient {
    http: reqwest::Client,
    base_url: Url,
}

impl GraphClient {
    pub fn new(http: reqwest::Client) -> Self {
        Self::with_base_url(http, Url::parse(DEFAULT_BASE_URL).expect("URL fixa válida"))
    }

    /// Para testes: aponta para um servidor falso.
    pub fn with_base_url(http: reqwest::Client, base_url: Url) -> Self {
        Self { http, base_url }
    }

    pub async fn me(&self, token: &str) -> Result<User> {
        self.get_json(token, self.url("me")).await
    }

    pub async fn drive(&self, token: &str) -> Result<Drive> {
        self.get_json(token, self.url("me/drive")).await
    }

    /// Conteúdo de uma pasta, por caminho a partir da raiz do OneDrive (`""` = raiz). Segue a
    /// paginação até o fim.
    pub async fn children_by_path(&self, token: &str, path: &str) -> Result<Vec<DriveItem>> {
        let mut url = self.url(&children_resource(path));
        url.query_pairs_mut()
            .append_pair("$select", ITEM_FIELDS)
            .append_pair("$top", "200");

        let mut items = Vec::new();
        let mut next = Some(url);
        while let Some(url) = next {
            let page: Page<DriveItem> =
                self.get_json(token, url)
                    .await
                    .map_err(|error| match error {
                        GraphError::NotFound(_) => GraphError::NotFound(format!("/{path}")),
                        other => other,
                    })?;
            items.extend(page.value);
            next = page.next_link.and_then(|link| Url::parse(&link).ok());
        }
        Ok(items)
    }

    fn url(&self, resource: &str) -> Url {
        self.base_url
            .join(resource)
            .expect("recurso relativo válido")
    }

    async fn get_json<T: DeserializeOwned>(&self, token: &str, url: Url) -> Result<T> {
        let response = self.send_with_retry(token, url).await?;
        Ok(response.json().await?)
    }

    async fn send_with_retry(&self, token: &str, url: Url) -> Result<Response> {
        for attempt in 1..=MAX_ATTEMPTS {
            let response = self.http.get(url.clone()).bearer_auth(token).send().await?;
            let status = response.status();
            if status.is_success() {
                return Ok(response);
            }
            if is_retryable(status) {
                let wait = retry_after(&response).unwrap_or_else(|| backoff(attempt));
                tracing::warn!(%status, ?wait, attempt, "Graph limitou a chamada; nova tentativa");
                if attempt < MAX_ATTEMPTS {
                    tokio::time::sleep(wait).await;
                    continue;
                }
                return Err(GraphError::Throttled);
            }
            return Err(api_error(status, response).await);
        }
        Err(GraphError::Throttled)
    }
}

/// `me/drive/root/children` ou `me/drive/root:/A/B:/children`.
fn children_resource(path: &str) -> String {
    let segments: Vec<String> = path
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(|segment| utf8_percent_encode(segment, SEGMENT).to_string())
        .collect();
    if segments.is_empty() {
        "me/drive/root/children".into()
    } else {
        format!("me/drive/root:/{}:/children", segments.join("/"))
    }
}

fn is_retryable(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::TOO_MANY_REQUESTS
            | StatusCode::SERVICE_UNAVAILABLE
            | StatusCode::GATEWAY_TIMEOUT
    )
}

fn retry_after(response: &Response) -> Option<Duration> {
    let seconds: u64 = response
        .headers()
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()?;
    Some(Duration::from_secs(seconds.min(120)))
}

fn backoff(attempt: u32) -> Duration {
    Duration::from_secs(2u64.pow(attempt))
}

async fn api_error(status: StatusCode, response: Response) -> GraphError {
    let body = response.text().await.unwrap_or_default();
    let detail = serde_json::from_str::<ApiErrorBody>(&body)
        .ok()
        .map(|body| body.error);
    let (code, message) = detail
        .map(|detail| (detail.code, detail.message))
        .unwrap_or_else(|| (String::new(), body));
    if status == StatusCode::NOT_FOUND {
        return GraphError::NotFound(message);
    }
    GraphError::Api {
        status: status.as_u16(),
        code,
        message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn client_for(server: &MockServer) -> GraphClient {
        GraphClient::with_base_url(
            reqwest::Client::new(),
            Url::parse(&format!("{}/v1.0/", server.uri())).unwrap(),
        )
    }

    #[test]
    fn children_resource_encodes_each_segment() {
        assert_eq!(children_resource(""), "me/drive/root/children");
        assert_eq!(children_resource("/"), "me/drive/root/children");
        assert_eq!(
            children_resource("Acervo/jogos/Pokémon X (USA)#1"),
            "me/drive/root:/Acervo/jogos/Pok%C3%A9mon%20X%20(USA)%231:/children"
        );
    }

    #[tokio::test]
    async fn reads_me_and_drive_quota() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1.0/me"))
            .and(header("authorization", "Bearer tk"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "u1", "displayName": "Davi", "userPrincipalName": "davi@outlook.com"
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1.0/me/drive"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "d1", "driveType": "personal",
                "quota": { "total": 1000, "used": 400, "remaining": 600, "deleted": 0 }
            })))
            .mount(&server)
            .await;

        let client = client_for(&server);
        let me = client.me("tk").await.unwrap();
        let drive = client.drive("tk").await.unwrap();

        assert_eq!(me.email(), "davi@outlook.com");
        assert_eq!(drive.quota.unwrap().used, 400);
    }

    #[tokio::test]
    async fn follows_pagination() {
        let server = MockServer::start().await;
        let next = format!("{}/v1.0/next-page", server.uri());
        Mock::given(method("GET"))
            .and(path("/v1.0/me/drive/root:/Acervo:/children"))
            .and(query_param("$top", "200"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "value": [{ "id": "1", "name": "jogos", "size": 10, "folder": { "childCount": 3 } }],
                "@odata.nextLink": next
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1.0/next-page"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "value": [{ "id": "2", "name": "leia.txt", "size": 5, "file": { "mimeType": "text/plain" } }]
            })))
            .mount(&server)
            .await;

        let items = client_for(&server)
            .children_by_path("tk", "Acervo")
            .await
            .unwrap();

        assert_eq!(items.len(), 2);
        assert!(items[0].is_folder());
        assert!(!items[1].is_folder());
    }

    #[tokio::test]
    async fn missing_folder_is_not_found() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(404).set_body_json(serde_json::json!({
                "error": { "code": "itemNotFound", "message": "Item does not exist" }
            })))
            .mount(&server)
            .await;

        let error = client_for(&server)
            .children_by_path("tk", "Acervo")
            .await
            .unwrap_err();

        assert!(matches!(error, GraphError::NotFound(path) if path == "/Acervo"));
    }

    #[tokio::test(start_paused = true)]
    async fn retries_after_throttling() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1.0/me"))
            .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "3"))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1.0/me"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({ "id": "u1" })),
            )
            .mount(&server)
            .await;

        let me = client_for(&server).me("tk").await.unwrap();

        assert_eq!(me.id, "u1");
    }
}
