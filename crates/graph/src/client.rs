//! Chamadas ao Microsoft Graph com o access token de uma conta.

use std::time::Duration;

use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use reqwest::{Response, StatusCode};
use serde::de::DeserializeOwned;
use url::Url;

use crate::error::{GraphError, Result};
use crate::models::{ApiErrorBody, DeltaPage, Drive, DriveItem, Page, UploadSession, User};

pub const DEFAULT_BASE_URL: &str = "https://graph.microsoft.com/v1.0/";

/// Campos pedidos ao listar pastas (o resto não é usado e só pesaria na resposta).
const ITEM_FIELDS: &str = "id,name,size,folder,file,lastModifiedDateTime";

/// Campos pedidos ao delta: os da listagem mais o pai, a marca de apagado e a de raiz.
const DELTA_FIELDS: &str =
    "id,name,size,folder,file,lastModifiedDateTime,parentReference,deleted,root";

/// Campos pedidos ao ler um item antes de gravar: os do delta mais a versão (`eTag`).
const WRITE_FIELDS: &str =
    "id,name,size,folder,file,lastModifiedDateTime,parentReference,deleted,root,eTag,cTag";

/// Maior arquivo enviado numa chamada só; acima disso, sessão de upload em blocos.
pub const SIMPLE_UPLOAD_MAX: u64 = 4 * 1024 * 1024;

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

/// Num nome de arquivo, também as barras (não existem em nomes válidos, mas por garantia).
const NAME: &AsciiSet = &SEGMENT.add(b'/').add(b'\\');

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

    /// Um item pelo caminho a partir da raiz (ex.: a pasta-base `Acervo`).
    pub async fn item_by_path(&self, token: &str, path: &str) -> Result<DriveItem> {
        let mut url = self.url(&path_resource(path, ""));
        url.query_pairs_mut().append_pair("$select", DELTA_FIELDS);
        self.get_json(token, url)
            .await
            .map_err(|error| match error {
                GraphError::NotFound(_) => GraphError::NotFound(format!("/{path}")),
                other => other,
            })
    }

    /// Link de download direto do conteúdo, já autenticado e válido por pouco tempo (cerca de
    /// uma hora). Vem com o tamanho atual, para conferir se o arquivo mudou.
    pub async fn download_url(&self, token: &str, item_id: &str) -> Result<(Url, u64)> {
        #[derive(serde::Deserialize)]
        struct Download {
            #[serde(rename = "@microsoft.graph.downloadUrl")]
            url: Option<String>,
            #[serde(default)]
            size: u64,
        }
        // Sem `$select`: com ele o OneDrive pessoal pode omitir o `@microsoft.graph.downloadUrl`,
        // que é uma anotação e não um campo do item.
        let url = self.url(&format!(
            "me/drive/items/{}",
            utf8_percent_encode(item_id, SEGMENT)
        ));
        let download: Download = self.get_json(token, url).await?;
        let url = download
            .url
            .and_then(|url| Url::parse(&url).ok())
            .ok_or_else(|| GraphError::Api {
                status: 200,
                code: "noDownloadUrl".into(),
                message: format!("o OneDrive não deu link de download para o item {item_id}"),
            })?;
        Ok((url, download.size))
    }

    /// Baixa o trecho `range` (fim exclusivo) de um link de [`Self::download_url`]. A resposta é
    /// lida aos pedaços com `Response::chunk`. Link vencido vira [`GraphError::DownloadExpired`].
    pub async fn download_range(&self, url: &Url, range: std::ops::Range<u64>) -> Result<Response> {
        if range.is_empty() {
            return Err(GraphError::Login("trecho vazio".into()));
        }
        let header = format!("bytes={}-{}", range.start, range.end - 1);
        for attempt in 1..=MAX_ATTEMPTS {
            // Link pré-autenticado: sem o token.
            let response = self
                .http
                .get(url.clone())
                .header(reqwest::header::RANGE, &header)
                .send()
                .await
                .map_err(network)?;
            let status = response.status();
            if status == StatusCode::PARTIAL_CONTENT
                || (status == StatusCode::OK && range.start == 0)
            {
                return Ok(response);
            }
            if status == StatusCode::OK {
                return Err(GraphError::Api {
                    status: status.as_u16(),
                    code: "rangeIgnored".into(),
                    message: "o servidor devolveu o arquivo inteiro em vez do trecho".into(),
                });
            }
            if matches!(status.as_u16(), 401 | 403 | 404 | 410) {
                return Err(GraphError::DownloadExpired);
            }
            if is_retryable(status) && attempt < MAX_ATTEMPTS {
                let wait = retry_after(&response).unwrap_or_else(|| backoff(attempt));
                tokio::time::sleep(wait).await;
                continue;
            }
            return Err(api_error(status, response).await);
        }
        Err(GraphError::Throttled)
    }

    /// Primeira página do delta de uma pasta (`folder_id`) ou do OneDrive inteiro (`None`).
    pub fn delta_start(&self, folder_id: Option<&str>) -> Url {
        let resource = match folder_id {
            Some(id) => format!("me/drive/items/{}/delta", utf8_percent_encode(id, SEGMENT)),
            None => "me/drive/root/delta".into(),
        };
        let mut url = self.url(&resource);
        url.query_pairs_mut().append_pair("$select", DELTA_FIELDS);
        url
    }

    /// Uma página do delta. `410 Gone` vira [`GraphError::ResyncRequired`].
    pub async fn delta_page(&self, token: &str, url: &Url) -> Result<DeltaPage> {
        match self.get_json(token, url.clone()).await {
            Err(GraphError::Api { status: 410, .. }) => Err(GraphError::ResyncRequired),
            other => other,
        }
    }

    // ---- Escrita ----

    /// Um item pelo ID, com a versão (`eTag`).
    pub async fn item(&self, token: &str, item_id: &str) -> Result<DriveItem> {
        let mut url = self.url(&item_resource(item_id, ""));
        url.query_pairs_mut().append_pair("$select", WRITE_FIELDS);
        self.get_json(token, url).await
    }

    /// Um filho de uma pasta pelo nome.
    pub async fn child(&self, token: &str, parent_id: &str, name: &str) -> Result<DriveItem> {
        let mut url = self.url(&child_resource(parent_id, name, ""));
        url.query_pairs_mut().append_pair("$select", WRITE_FIELDS);
        self.get_json(token, url).await
    }

    /// Cria uma pasta. Se já existir uma com esse nome, devolve a que existe.
    pub async fn create_folder(
        &self,
        token: &str,
        parent_id: &str,
        name: &str,
    ) -> Result<DriveItem> {
        let url = self.url(&item_resource(parent_id, "/children"));
        let body = serde_json::json!({
            "name": name,
            "folder": {},
            "@microsoft.graph.conflictBehavior": "fail",
        });
        let result = self
            .send_json(|| self.http.post(url.clone()).bearer_auth(token).json(&body))
            .await;
        match result {
            Err(GraphError::Conflict(_)) => {
                let existing = self.child(token, parent_id, name).await?;
                if existing.is_folder() {
                    Ok(existing)
                } else {
                    Err(GraphError::Conflict(format!(
                        "já existe um arquivo chamado {name}"
                    )))
                }
            }
            other => other,
        }
    }

    /// Envia um arquivo novo pequeno (até [`SIMPLE_UPLOAD_MAX`]). Nunca sobrescreve: se já existir
    /// um item com esse nome, devolve [`GraphError::Conflict`].
    pub async fn upload_new(
        &self,
        token: &str,
        parent_id: &str,
        name: &str,
        content: Vec<u8>,
    ) -> Result<DriveItem> {
        let mut url = self.url(&child_resource(parent_id, name, "/content"));
        url.query_pairs_mut()
            .append_pair("@microsoft.graph.conflictBehavior", "fail");
        self.send_json(|| {
            self.http
                .put(url.clone())
                .bearer_auth(token)
                .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
                .body(content.clone())
        })
        .await
    }

    /// Troca o conteúdo de um arquivo pequeno. Com `if_match`, só grava se o item ainda estiver
    /// nessa versão (senão, [`GraphError::Conflict`]).
    pub async fn upload_replace(
        &self,
        token: &str,
        item_id: &str,
        content: Vec<u8>,
        if_match: Option<&str>,
    ) -> Result<DriveItem> {
        let url = self.url(&item_resource(item_id, "/content"));
        self.send_json(|| {
            let request = self
                .http
                .put(url.clone())
                .bearer_auth(token)
                .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
                .body(content.clone());
            match if_match {
                Some(tag) => request.header(reqwest::header::IF_MATCH, tag),
                None => request,
            }
        })
        .await
    }

    /// Grava a data do arquivo no computador (`fileSystemInfo`), para a nuvem mostrar a data real
    /// e não a do envio. `modified` em RFC 3339.
    pub async fn set_modified(
        &self,
        token: &str,
        item_id: &str,
        modified: &str,
    ) -> Result<DriveItem> {
        let url = self.url(&item_resource(item_id, ""));
        let body = serde_json::json!({ "fileSystemInfo": { "lastModifiedDateTime": modified } });
        self.send_json(|| self.http.patch(url.clone()).bearer_auth(token).json(&body))
            .await
    }

    /// Abre uma sessão de upload para um arquivo novo (nunca sobrescreve). Com `modified`, o item
    /// fica com essa data do computador.
    pub async fn upload_session_new(
        &self,
        token: &str,
        parent_id: &str,
        name: &str,
        modified: Option<&str>,
    ) -> Result<UploadSession> {
        let url = self.url(&child_resource(parent_id, name, "/createUploadSession"));
        let mut item =
            serde_json::json!({ "@microsoft.graph.conflictBehavior": "fail", "name": name });
        if let Some(modified) = modified {
            item["fileSystemInfo"] = serde_json::json!({ "lastModifiedDateTime": modified });
        }
        let body = serde_json::json!({ "item": item });
        self.send_json(|| self.http.post(url.clone()).bearer_auth(token).json(&body))
            .await
    }

    /// Abre uma sessão de upload que troca o conteúdo de um arquivo existente.
    pub async fn upload_session_replace(
        &self,
        token: &str,
        item_id: &str,
        if_match: Option<&str>,
        modified: Option<&str>,
    ) -> Result<UploadSession> {
        let url = self.url(&item_resource(item_id, "/createUploadSession"));
        let mut item = serde_json::json!({ "@microsoft.graph.conflictBehavior": "replace" });
        if let Some(modified) = modified {
            item["fileSystemInfo"] = serde_json::json!({ "lastModifiedDateTime": modified });
        }
        let body = serde_json::json!({ "item": item });
        self.send_json(|| {
            let request = self.http.post(url.clone()).bearer_auth(token).json(&body);
            match if_match {
                Some(tag) => request.header(reqwest::header::IF_MATCH, tag),
                None => request,
            }
        })
        .await
    }

    /// Envia um bloco de uma sessão. `offset` + tamanho do bloco ≤ `total`; blocos que não são o
    /// último precisam ter tamanho múltiplo de 320 KiB.
    pub async fn upload_chunk(
        &self,
        upload_url: &str,
        offset: u64,
        total: u64,
        chunk: Vec<u8>,
    ) -> Result<UploadProgress> {
        let url = Url::parse(upload_url).map_err(|error| GraphError::Api {
            status: 0,
            code: "badUploadUrl".into(),
            message: error.to_string(),
        })?;
        let end = offset + chunk.len() as u64;
        let range = format!("bytes {offset}-{}/{total}", end.saturating_sub(1));
        // Link pré-autenticado: sem o token.
        let response = self
            .send(|| {
                self.http
                    .put(url.clone())
                    .header(reqwest::header::CONTENT_RANGE, &range)
                    .body(chunk.clone())
            })
            .await
            .map_err(|error| match error {
                GraphError::NotFound(_) => GraphError::UploadExpired,
                other => other,
            })?;
        if response.status() == StatusCode::ACCEPTED {
            #[derive(serde::Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Next {
                #[serde(default)]
                next_expected_ranges: Vec<String>,
            }
            let next: Next = response.json().await.map_err(network)?;
            return Ok(UploadProgress::Next(
                crate::models::next_offset(&next.next_expected_ranges).unwrap_or(end),
            ));
        }
        Ok(UploadProgress::Done(Box::new(
            response.json().await.map_err(network)?,
        )))
    }

    /// Onde uma sessão de upload parou (para continuar depois de reabrir o app).
    pub async fn upload_status(&self, upload_url: &str) -> Result<UploadSession> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Status {
            #[serde(default)]
            next_expected_ranges: Vec<String>,
        }
        let url = Url::parse(upload_url).map_err(|_| GraphError::UploadExpired)?;
        let response =
            self.send(|| self.http.get(url.clone()))
                .await
                .map_err(|error| match error {
                    GraphError::NotFound(_) => GraphError::UploadExpired,
                    other => other,
                })?;
        let status: Status = response.json().await.map_err(network)?;
        Ok(UploadSession {
            upload_url: upload_url.to_owned(),
            next_expected_ranges: status.next_expected_ranges,
        })
    }

    /// Descarta uma sessão de upload. Falha é ignorada (a sessão vence sozinha).
    pub async fn cancel_upload(&self, upload_url: &str) {
        if let Ok(url) = Url::parse(upload_url) {
            let _ = self.http.delete(url).send().await;
        }
    }

    /// Renomeia e/ou move um item (dentro da mesma conta).
    pub async fn move_item(
        &self,
        token: &str,
        item_id: &str,
        new_name: Option<&str>,
        new_parent_id: Option<&str>,
    ) -> Result<DriveItem> {
        let url = self.url(&item_resource(item_id, ""));
        let mut body = serde_json::Map::new();
        if let Some(name) = new_name {
            body.insert("name".into(), name.into());
        }
        if let Some(parent) = new_parent_id {
            body.insert(
                "parentReference".into(),
                serde_json::json!({ "id": parent }),
            );
        }
        let body = serde_json::Value::Object(body);
        self.send_json(|| self.http.patch(url.clone()).bearer_auth(token).json(&body))
            .await
    }

    /// Apaga um item (vai para a lixeira do OneDrive). Item que já não existe conta como apagado.
    pub async fn delete_item(&self, token: &str, item_id: &str) -> Result<()> {
        let url = self.url(&item_resource(item_id, ""));
        match self
            .send(|| self.http.delete(url.clone()).bearer_auth(token))
            .await
        {
            Ok(_) | Err(GraphError::NotFound(_)) => Ok(()),
            Err(error) => Err(error),
        }
    }

    fn url(&self, resource: &str) -> Url {
        self.base_url
            .join(resource)
            .expect("recurso relativo válido")
    }

    async fn get_json<T: DeserializeOwned>(&self, token: &str, url: Url) -> Result<T> {
        self.send_json(|| self.http.get(url.clone()).bearer_auth(token))
            .await
    }

    async fn send_json<T: DeserializeOwned>(
        &self,
        build: impl Fn() -> reqwest::RequestBuilder,
    ) -> Result<T> {
        let response = self.send(build).await?;
        response.json().await.map_err(network)
    }

    /// Manda o pedido montado por `build`, repetindo em 429/503/504.
    async fn send(&self, build: impl Fn() -> reqwest::RequestBuilder) -> Result<Response> {
        for attempt in 1..=MAX_ATTEMPTS {
            let response = build().send().await.map_err(network)?;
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

/// Resposta de um bloco de upload.
#[derive(Debug)]
pub enum UploadProgress {
    /// Falta mais: o próximo bloco começa em `offset`.
    Next(u64),
    /// O arquivo chegou inteiro.
    Done(Box<DriveItem>),
}

/// `me/drive/items/{id}{suffix}`.
fn item_resource(item_id: &str, suffix: &str) -> String {
    format!(
        "me/drive/items/{}{suffix}",
        utf8_percent_encode(item_id, SEGMENT)
    )
}

/// `me/drive/items/{parent}:/{name}:{suffix}`.
fn child_resource(parent_id: &str, name: &str, suffix: &str) -> String {
    format!(
        "me/drive/items/{}:/{}:{suffix}",
        utf8_percent_encode(parent_id, SEGMENT),
        utf8_percent_encode(name, NAME)
    )
}

/// `me/drive/root/children` ou `me/drive/root:/A/B:/children`.
fn children_resource(path: &str) -> String {
    path_resource(path, "/children")
}

/// `me/drive/root{suffix}` ou `me/drive/root:/A/B:{suffix}`, com cada segmento escapado.
fn path_resource(path: &str, suffix: &str) -> String {
    let segments: Vec<String> = path
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(|segment| utf8_percent_encode(segment, SEGMENT).to_string())
        .collect();
    if segments.is_empty() {
        format!("me/drive/root{suffix}")
    } else {
        format!("me/drive/root:/{}:{suffix}", segments.join("/"))
    }
}

/// Erro de rede sem a URL: links de download e de upload são pré-autenticados e não podem ir
/// para o log.
fn network(error: reqwest::Error) -> GraphError {
    GraphError::Network(error.without_url())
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
    if matches!(status.as_u16(), 409 | 412) {
        return GraphError::Conflict(message);
    }
    if status.as_u16() == 507 || code == "quotaLimitReached" {
        return GraphError::InsufficientStorage;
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

    #[tokio::test]
    async fn reads_delta_pages_with_hashes_and_deletions() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1.0/me/drive/items/base!1/delta"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "value": [
                    { "id": "f1", "name": "a.7z", "size": 9, "parentReference": { "id": "base!1" },
                      "file": { "hashes": { "sha1Hash": "AB", "quickXorHash": "qx" } } },
                    { "id": "f2", "name": "velho.7z", "parentReference": { "id": "base!1" },
                      "deleted": { "state": "deleted" } }
                ],
                "@odata.deltaLink": "https://graph.microsoft.com/v1.0/me/drive/items/base!1/delta?token=t1"
            })))
            .mount(&server)
            .await;
        let client = client_for(&server);

        let start = client.delta_start(Some("base!1"));
        let page = client.delta_page("tk", &start).await.unwrap();

        assert!(start.query().unwrap().contains("parentReference"));
        assert_eq!(page.value.len(), 2);
        assert_eq!(page.value[0].parent_id(), Some("base!1"));
        assert_eq!(
            page.value[0].hashes().unwrap().sha1_hash.as_deref(),
            Some("AB")
        );
        assert!(page.value[1].is_deleted());
        assert!(page.delta_link.unwrap().contains("token=t1"));
    }

    #[tokio::test]
    async fn missing_download_link_is_not_reported_as_missing_item() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1.0/me/drive/items/f1"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"id": "f1", "size": 10})),
            )
            .mount(&server)
            .await;

        let error = client_for(&server)
            .download_url("tk", "f1")
            .await
            .unwrap_err();

        assert!(matches!(error, GraphError::Api { ref code, .. } if code == "noDownloadUrl"));
    }

    #[tokio::test]
    async fn downloads_a_range_from_the_direct_link() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1.0/me/drive/items/f1"))
            // Com `$select` o OneDrive pessoal pode omitir o link.
            .and(wiremock::matchers::query_param_is_missing("$select"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "f1", "size": 10,
                "@microsoft.graph.downloadUrl": format!("{}/dl/f1?tempauth=x", server.uri())
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/dl/f1"))
            .and(wiremock::matchers::header("range", "bytes=2-5"))
            .respond_with(ResponseTemplate::new(206).set_body_bytes(b"2345".to_vec()))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/dl/old"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&server)
            .await;
        let client = client_for(&server);

        let (url, size) = client.download_url("tk", "f1").await.unwrap();
        let mut response = client.download_range(&url, 2..6).await.unwrap();
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.unwrap() {
            body.extend_from_slice(&chunk);
        }
        let old = Url::parse(&format!("{}/dl/old", server.uri())).unwrap();

        assert_eq!(size, 10);
        assert_eq!(body, b"2345");
        assert!(matches!(
            client.download_range(&old, 0..4).await.unwrap_err(),
            GraphError::DownloadExpired
        ));
    }

    #[test]
    fn deleted_items_without_name_decode() {
        let page: DeltaPage = serde_json::from_value(serde_json::json!({
            "value": [{ "id": "x1", "deleted": { "state": "deleted" },
                        "parentReference": { "id": "p" } }]
        }))
        .unwrap();
        assert!(page.value[0].is_deleted());
        assert_eq!(page.value[0].name, "");
    }

    #[tokio::test]
    async fn expired_delta_link_requires_resync() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(410).set_body_json(serde_json::json!({
                "error": { "code": "resyncRequired", "message": "resync" }
            })))
            .mount(&server)
            .await;
        let client = client_for(&server);

        let error = client
            .delta_page("tk", &client.delta_start(None))
            .await
            .unwrap_err();

        assert!(matches!(error, GraphError::ResyncRequired));
    }

    #[tokio::test]
    async fn finds_base_folder_by_path() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1.0/me/drive/root:/Acervo:"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "base!1", "name": "Acervo", "folder": { "childCount": 4 }
            })))
            .mount(&server)
            .await;

        let item = client_for(&server)
            .item_by_path("tk", "Acervo")
            .await
            .unwrap();

        assert_eq!(item.id, "base!1");
        assert!(item.is_folder());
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

    #[tokio::test]
    async fn uploads_a_new_small_file_without_overwriting() {
        let server = MockServer::start().await;
        Mock::given(method("PUT"))
            .and(path("/v1.0/me/drive/items/p1:/a%20b.srm:/content"))
            .and(query_param("@microsoft.graph.conflictBehavior", "fail"))
            .and(header("authorization", "Bearer tk"))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "id": "n1", "name": "a b.srm", "size": 3, "file": {},
                "parentReference": { "id": "p1" }, "eTag": "e1"
            })))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/v1.0/me/drive/items/p1:/existe.srm:/content"))
            .respond_with(ResponseTemplate::new(409).set_body_json(serde_json::json!({
                "error": { "code": "nameAlreadyExists", "message": "Name already exists" }
            })))
            .mount(&server)
            .await;
        let client = client_for(&server);

        let item = client
            .upload_new("tk", "p1", "a b.srm", b"abc".to_vec())
            .await
            .unwrap();
        let error = client
            .upload_new("tk", "p1", "existe.srm", b"abc".to_vec())
            .await
            .unwrap_err();

        assert_eq!(item.id, "n1");
        assert_eq!(item.e_tag.as_deref(), Some("e1"));
        assert!(matches!(error, GraphError::Conflict(_)));
    }

    #[tokio::test]
    async fn replacing_content_sends_if_match_and_reports_conflict() {
        let server = MockServer::start().await;
        Mock::given(method("PUT"))
            .and(path("/v1.0/me/drive/items/f1/content"))
            .and(header("if-match", "velho"))
            .respond_with(ResponseTemplate::new(412).set_body_json(serde_json::json!({
                "error": { "code": "resourceModified", "message": "ETag mismatch" }
            })))
            .mount(&server)
            .await;

        let error = client_for(&server)
            .upload_replace("tk", "f1", b"x".to_vec(), Some("velho"))
            .await
            .unwrap_err();

        assert!(matches!(error, GraphError::Conflict(_)));
    }

    #[tokio::test]
    async fn creating_an_existing_folder_returns_the_existing_one() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1.0/me/drive/items/p1/children"))
            .respond_with(ResponseTemplate::new(409).set_body_json(serde_json::json!({
                "error": { "code": "nameAlreadyExists", "message": "exists" }
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1.0/me/drive/items/p1:/saves:"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "d9", "name": "saves", "folder": { "childCount": 0 }
            })))
            .mount(&server)
            .await;

        let folder = client_for(&server)
            .create_folder("tk", "p1", "saves")
            .await
            .unwrap();

        assert_eq!(folder.id, "d9");
    }

    #[tokio::test]
    async fn uploads_in_chunks_through_a_session() {
        let server = MockServer::start().await;
        let upload_url = format!("{}/up/s1", server.uri());
        Mock::given(method("POST"))
            .and(path(
                "/v1.0/me/drive/items/p1:/grande.bin:/createUploadSession",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "uploadUrl": upload_url, "nextExpectedRanges": ["0-"]
            })))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/up/s1"))
            .and(header("content-range", "bytes 0-3/6"))
            .respond_with(ResponseTemplate::new(202).set_body_json(serde_json::json!({
                "nextExpectedRanges": ["4-5"]
            })))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/up/s1"))
            .and(header("content-range", "bytes 4-5/6"))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "id": "g1", "name": "grande.bin", "size": 6, "file": {}
            })))
            .mount(&server)
            .await;
        let client = client_for(&server);

        let session = client
            .upload_session_new("tk", "p1", "grande.bin", None)
            .await
            .unwrap();
        let first = client
            .upload_chunk(&session.upload_url, 0, 6, b"0123".to_vec())
            .await
            .unwrap();
        let last = client
            .upload_chunk(&session.upload_url, 4, 6, b"45".to_vec())
            .await
            .unwrap();

        assert_eq!(session.next_offset(), Some(0));
        assert!(matches!(first, UploadProgress::Next(4)));
        assert!(matches!(last, UploadProgress::Done(item) if item.id == "g1"));
    }

    #[tokio::test]
    async fn moves_and_deletes_items() {
        let server = MockServer::start().await;
        Mock::given(method("PATCH"))
            .and(path("/v1.0/me/drive/items/f1"))
            .and(wiremock::matchers::body_json(serde_json::json!({
                "name": "novo.srm", "parentReference": { "id": "p2" }
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "f1", "name": "novo.srm", "parentReference": { "id": "p2" }
            })))
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path("/v1.0/me/drive/items/f1"))
            .respond_with(ResponseTemplate::new(204))
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path("/v1.0/me/drive/items/sumiu"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let client = client_for(&server);

        let moved = client
            .move_item("tk", "f1", Some("novo.srm"), Some("p2"))
            .await
            .unwrap();
        client.delete_item("tk", "f1").await.unwrap();
        client.delete_item("tk", "sumiu").await.unwrap();

        assert_eq!(moved.parent_id(), Some("p2"));
    }

    #[tokio::test]
    async fn sends_the_computer_date_with_uploads() {
        use wiremock::matchers::body_partial_json;
        let server = MockServer::start().await;
        let date = serde_json::json!({ "fileSystemInfo": { "lastModifiedDateTime": "2026-12-29T10:00:00Z" } });
        Mock::given(method("POST"))
            .and(path("/v1.0/me/drive/items/p1:/a.bin:/createUploadSession"))
            .and(body_partial_json(
                serde_json::json!({ "item": date.clone() }),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "uploadUrl": format!("{}/up/s1", server.uri()), "nextExpectedRanges": ["0-"]
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path("/v1.0/me/drive/items/i1"))
            .and(body_partial_json(date))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "i1", "name": "a.bin", "size": 1, "file": {}, "cTag": "c2"
            })))
            .expect(1)
            .mount(&server)
            .await;
        let client = client_for(&server);

        client
            .upload_session_new("tk", "p1", "a.bin", Some("2026-12-29T10:00:00Z"))
            .await
            .unwrap();
        let item = client
            .set_modified("tk", "i1", "2026-12-29T10:00:00Z")
            .await
            .unwrap();
        assert_eq!(item.c_tag.as_deref(), Some("c2"));
    }
}
