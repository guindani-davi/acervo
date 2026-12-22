//! Login OAuth 2.0 de contas pessoais da Microsoft: código de autorização com PKCE, sem segredo
//! (app de desktop é um cliente público).

use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::Rng as _;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use url::Url;

use crate::error::{GraphError, Result};
use crate::loopback::LoopbackServer;

/// Client ID do app "Acervo" registrado no Microsoft Entra (contas pessoais). Não é segredo.
pub const DEFAULT_CLIENT_ID: &str = "9ec75fb5-4687-415d-aa2f-93dac06da223";

/// Endpoint `consumers`: só contas pessoais da Microsoft.
pub const DEFAULT_AUTHORITY: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0/";

/// `offline_access` traz o refresh token; `Files.ReadWrite` já cobre a fase de escrita, para não
/// pedir um novo consentimento às contas depois.
pub const DEFAULT_SCOPES: &[&str] = &["offline_access", "User.Read", "Files.ReadWrite"];

/// Folga para renovar o access token antes de ele vencer.
const EXPIRY_MARGIN: Duration = Duration::from_secs(120);

#[derive(Debug, Clone)]
pub struct AuthConfig {
    pub client_id: String,
    /// Base dos endpoints `authorize` e `token` (termina com `/`).
    pub authority: Url,
    pub scopes: Vec<String>,
}

impl AuthConfig {
    pub fn new(client_id: impl Into<String>) -> Self {
        Self {
            client_id: client_id.into(),
            authority: Url::parse(DEFAULT_AUTHORITY).expect("URL fixa válida"),
            scopes: DEFAULT_SCOPES
                .iter()
                .map(|scope| (*scope).to_owned())
                .collect(),
        }
    }

    fn endpoint(&self, name: &str) -> Url {
        self.authority.join(name).expect("nome de endpoint válido")
    }

    fn scope(&self) -> String {
        self.scopes.join(" ")
    }
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self::new(DEFAULT_CLIENT_ID)
    }
}

/// Tokens de uma conta.
#[derive(Clone)]
pub struct TokenSet {
    pub access_token: String,
    /// A Microsoft pode trocar o refresh token a cada renovação: o novo substitui o antigo.
    pub refresh_token: Option<String>,
    pub expires_at: Instant,
}

impl TokenSet {
    /// Ainda dá para usar o access token (com folga).
    pub fn is_fresh(&self) -> bool {
        Instant::now() + EXPIRY_MARGIN < self.expires_at
    }
}

impl std::fmt::Debug for TokenSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Nunca imprimir tokens em logs.
        f.debug_struct("TokenSet")
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// Um pedido de autorização em andamento: a URL para abrir no navegador e o que é preciso para
/// trocar o código pelos tokens.
#[derive(Debug)]
pub struct AuthorizationRequest {
    pub url: Url,
    pub state: String,
    pub redirect_uri: String,
    verifier: String,
}

#[derive(Debug, Clone)]
pub struct OAuthClient {
    http: reqwest::Client,
    config: AuthConfig,
}

impl OAuthClient {
    pub fn new(http: reqwest::Client, config: AuthConfig) -> Self {
        Self { http, config }
    }

    pub fn config(&self) -> &AuthConfig {
        &self.config
    }

    /// Monta a URL de login. `prompt=select_account` deixa escolher outra conta mesmo com uma já
    /// conectada no navegador, o que é o caso normal aqui (4 contas).
    pub fn authorization_request(&self, redirect_uri: &str) -> AuthorizationRequest {
        let verifier = random_token(64);
        let state = random_token(32);
        let mut url = self.config.endpoint("authorize");
        url.query_pairs_mut()
            .append_pair("client_id", &self.config.client_id)
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("response_mode", "query")
            .append_pair("scope", &self.config.scope())
            .append_pair("state", &state)
            .append_pair("code_challenge", &pkce_challenge(&verifier))
            .append_pair("code_challenge_method", "S256")
            .append_pair("prompt", "select_account");
        AuthorizationRequest {
            url,
            state,
            redirect_uri: redirect_uri.to_owned(),
            verifier,
        }
    }

    /// Troca o código recebido na porta local pelos tokens.
    pub async fn exchange_code(
        &self,
        request: &AuthorizationRequest,
        code: &str,
    ) -> Result<TokenSet> {
        self.token_request(&[
            ("client_id", self.config.client_id.as_str()),
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", request.redirect_uri.as_str()),
            ("code_verifier", request.verifier.as_str()),
            ("scope", &self.config.scope()),
        ])
        .await
    }

    /// Renova o access token. `invalid_grant` vira [`GraphError::ReauthenticationRequired`].
    pub async fn refresh(&self, refresh_token: &str) -> Result<TokenSet> {
        let result = self
            .token_request(&[
                ("client_id", self.config.client_id.as_str()),
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh_token),
                ("scope", &self.config.scope()),
            ])
            .await;
        match result {
            Err(GraphError::OAuth { code, description })
                if code == "invalid_grant" || code == "interaction_required" =>
            {
                Err(GraphError::ReauthenticationRequired(description))
            }
            other => other,
        }
    }

    /// Login completo: abre a porta local, chama `open_browser` com a URL de login, espera o
    /// redirecionamento e troca o código pelos tokens.
    pub async fn login_interactive<F>(&self, open_browser: F, timeout: Duration) -> Result<TokenSet>
    where
        F: FnOnce(&Url) -> std::io::Result<()>,
    {
        let server = LoopbackServer::bind().await?;
        let request = self.authorization_request(&server.redirect_uri());
        open_browser(&request.url)?;
        let code = tokio::time::timeout(timeout, server.wait_for_code(&request.state))
            .await
            .map_err(|_| GraphError::Login("o tempo para entrar acabou".into()))??;
        self.exchange_code(&request, &code).await
    }

    async fn token_request(&self, form: &[(&str, &str)]) -> Result<TokenSet> {
        let response = self
            .http
            .post(self.config.endpoint("token"))
            .form(form)
            .send()
            .await?;
        let status = response.status();
        let body = response.text().await?;
        if !status.is_success() {
            let error: TokenErrorBody = serde_json::from_str(&body).unwrap_or(TokenErrorBody {
                error: format!("http_{}", status.as_u16()),
                error_description: String::new(),
            });
            return Err(GraphError::OAuth {
                code: error.error,
                description: first_line(&error.error_description),
            });
        }
        let tokens: TokenResponse = serde_json::from_str(&body)
            .map_err(|error| GraphError::Login(format!("resposta de token inválida: {error}")))?;
        Ok(TokenSet {
            access_token: tokens.access_token,
            refresh_token: tokens.refresh_token,
            expires_at: Instant::now() + Duration::from_secs(tokens.expires_in),
        })
    }
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    expires_in: u64,
}

#[derive(Deserialize)]
struct TokenErrorBody {
    #[serde(default)]
    error: String,
    #[serde(default)]
    error_description: String,
}

/// A descrição de erro da Microsoft traz trace id e horário nas linhas seguintes.
fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or_default().trim().to_owned()
}

/// `code_challenge` do PKCE (S256): base64url sem preenchimento do SHA-256 do verifier.
pub fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// Texto aleatório com caracteres permitidos no verifier do PKCE (RFC 7636).
fn random_token(len: usize) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~";
    let mut bytes = vec![0u8; len];
    rand::rng().fill_bytes(&mut bytes);
    bytes
        .iter()
        .map(|byte| ALPHABET[usize::from(*byte) % ALPHABET.len()] as char)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{body_string_contains, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn client_for(server: &MockServer) -> OAuthClient {
        let mut config = AuthConfig::new("client-123");
        config.authority = Url::parse(&format!("{}/consumers/oauth2/v2.0/", server.uri())).unwrap();
        OAuthClient::new(reqwest::Client::new(), config)
    }

    #[test]
    fn pkce_challenge_matches_rfc_7636_example() {
        // Exemplo do apêndice B da RFC 7636.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            pkce_challenge(verifier),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn authorization_url_has_pkce_and_account_picker() {
        let client = OAuthClient::new(reqwest::Client::new(), AuthConfig::default());
        let request = client.authorization_request("http://localhost:5000");
        let pairs: std::collections::HashMap<_, _> =
            request.url.query_pairs().into_owned().collect();

        assert!(request.url.as_str().starts_with(DEFAULT_AUTHORITY));
        assert_eq!(pairs["client_id"], DEFAULT_CLIENT_ID);
        assert_eq!(pairs["redirect_uri"], "http://localhost:5000");
        assert_eq!(pairs["code_challenge_method"], "S256");
        assert_eq!(pairs["code_challenge"], pkce_challenge(&request.verifier));
        assert_eq!(pairs["state"], request.state);
        assert_eq!(pairs["prompt"], "select_account");
        assert!(pairs["scope"].contains("offline_access"));
        assert_eq!(request.verifier.len(), 64);
    }

    #[tokio::test]
    async fn exchange_code_sends_verifier_and_reads_tokens() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/consumers/oauth2/v2.0/token"))
            .and(body_string_contains("grant_type=authorization_code"))
            .and(body_string_contains("code=abc"))
            .and(body_string_contains("code_verifier="))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "access_token": "at", "refresh_token": "rt", "expires_in": 3600, "token_type": "Bearer"
            })))
            .expect(1)
            .mount(&server)
            .await;

        let client = client_for(&server);
        let request = client.authorization_request("http://localhost:1");
        let tokens = client.exchange_code(&request, "abc").await.unwrap();

        assert_eq!(tokens.access_token, "at");
        assert_eq!(tokens.refresh_token.as_deref(), Some("rt"));
        assert!(tokens.is_fresh());
    }

    #[tokio::test]
    async fn revoked_refresh_token_requires_new_login() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/consumers/oauth2/v2.0/token"))
            .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({
                "error": "invalid_grant",
                "error_description": "AADSTS70000: token expirado.\r\nTrace ID: x"
            })))
            .mount(&server)
            .await;

        let error = client_for(&server).refresh("velho").await.unwrap_err();

        match error {
            GraphError::ReauthenticationRequired(description) => {
                assert_eq!(description, "AADSTS70000: token expirado.");
            }
            other => panic!("esperava ReauthenticationRequired, veio {other:?}"),
        }
    }

    #[tokio::test]
    async fn interactive_login_receives_code_on_loopback() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/consumers/oauth2/v2.0/token"))
            .and(body_string_contains("code=from-browser"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "access_token": "at", "refresh_token": "rt", "expires_in": 3600
            })))
            .mount(&server)
            .await;
        let client = client_for(&server);

        // O "navegador" segue o redirecionamento como a Microsoft faria.
        let tokens = client
            .login_interactive(
                |url| {
                    let pairs: std::collections::HashMap<_, _> =
                        url.query_pairs().into_owned().collect();
                    let target = format!(
                        "{}/?code=from-browser&state={}",
                        pairs["redirect_uri"].replace("localhost", "127.0.0.1"),
                        pairs["state"]
                    );
                    tokio::spawn(async move {
                        let _ = reqwest::get(target).await;
                    });
                    Ok(())
                },
                Duration::from_secs(5),
            )
            .await
            .unwrap();

        assert_eq!(tokens.access_token, "at");
    }
}
