//! Servidor HTTP mínimo numa porta local que recebe o redirecionamento do login
//! (`http://localhost:<porta>/?code=...&state=...`).
//!
//! A Microsoft aceita qualquer porta quando o redirect URI registrado é `http://localhost`. O
//! navegador pode resolver `localhost` para IPv4 ou IPv6, então a porta é aberta nos dois.

use std::collections::HashMap;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use url::Url;

use crate::error::{GraphError, Result};

pub struct LoopbackServer {
    port: u16,
    v4: TcpListener,
    v6: Option<TcpListener>,
}

/// O que chegou numa requisição ao servidor local.
enum Callback {
    Code(String),
    Denied(String),
    /// Outra requisição (ex.: `/favicon.ico`) ou `state` que não confere: ignorar.
    Ignored,
}

impl LoopbackServer {
    pub async fn bind() -> Result<Self> {
        let v4 = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).await?;
        let port = v4.local_addr()?.port();
        let v6 = TcpListener::bind(SocketAddr::from((Ipv6Addr::LOCALHOST, port)))
            .await
            .ok();
        Ok(Self { port, v4, v6 })
    }

    pub fn redirect_uri(&self) -> String {
        format!("http://localhost:{}", self.port)
    }

    /// Espera o redirecionamento com o `state` esperado e devolve o código.
    pub async fn wait_for_code(self, expected_state: &str) -> Result<String> {
        loop {
            let (stream, _) = match &self.v6 {
                Some(v6) => tokio::select! {
                    accepted = self.v4.accept() => accepted?,
                    accepted = v6.accept() => accepted?,
                },
                None => self.v4.accept().await?,
            };
            match handle(stream, expected_state).await {
                Ok(Callback::Code(code)) => return Ok(code),
                Ok(Callback::Denied(reason)) => return Err(GraphError::Login(reason)),
                Ok(Callback::Ignored) => {}
                Err(error) => tracing::debug!(%error, "requisição local inválida ignorada"),
            }
        }
    }
}

async fn handle(stream: TcpStream, expected_state: &str) -> std::io::Result<Callback> {
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    reader.read_line(&mut request_line).await?;
    // Consome os cabeçalhos até a linha em branco.
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).await? == 0 || line == "\r\n" || line == "\n" {
            break;
        }
    }

    let callback = parse_request_line(&request_line, expected_state);
    let (status, page) = match &callback {
        Callback::Code(_) => (
            "200 OK",
            page(
                "Conta conectada",
                "Pode fechar esta aba e voltar ao Acervo.",
            ),
        ),
        Callback::Denied(reason) => ("200 OK", page("O login não foi concluído", reason)),
        Callback::Ignored => ("404 Not Found", String::new()),
    };
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );
    let mut stream = reader.into_inner();
    stream.write_all(response.as_bytes()).await?;
    stream.shutdown().await?;
    Ok(callback)
}

fn parse_request_line(line: &str, expected_state: &str) -> Callback {
    let mut parts = line.split_whitespace();
    let (Some("GET"), Some(target)) = (parts.next(), parts.next()) else {
        return Callback::Ignored;
    };
    let Ok(url) = Url::parse(&format!("http://localhost{target}")) else {
        return Callback::Ignored;
    };
    if url.path() != "/" {
        return Callback::Ignored;
    }
    let query: HashMap<_, _> = url.query_pairs().into_owned().collect();
    if query.get("state").map(String::as_str) != Some(expected_state) {
        return Callback::Ignored;
    }
    if let Some(code) = query.get("code") {
        return Callback::Code(code.clone());
    }
    let reason = query
        .get("error_description")
        .or_else(|| query.get("error"))
        .cloned()
        .unwrap_or_else(|| "resposta sem código".into());
    Callback::Denied(reason)
}

/// Página simples mostrada no navegador depois do login.
fn page(title: &str, message: &str) -> String {
    let escape = |text: &str| {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    format!(
        "<!doctype html><html lang=\"pt-BR\"><head><meta charset=\"utf-8\"><title>Acervo</title>\
         <style>body{{font-family:system-ui,sans-serif;display:grid;place-items:center;min-height:90vh;margin:0;color:#1f2937}}\
         main{{max-width:28rem;padding:2rem}}h1{{font-size:1.25rem;font-weight:500;margin:0 0 .5rem}}p{{margin:0;color:#4b5563}}</style>\
         </head><body><main><h1>{}</h1><p>{}</p></main></body></html>",
        escape(title),
        escape(message)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_code_when_state_matches() {
        let callback = parse_request_line("GET /?code=abc&state=s1 HTTP/1.1\r\n", "s1");
        assert!(matches!(callback, Callback::Code(code) if code == "abc"));
    }

    #[test]
    fn ignores_other_paths_and_wrong_state() {
        assert!(matches!(
            parse_request_line("GET /favicon.ico HTTP/1.1", "s1"),
            Callback::Ignored
        ));
        assert!(matches!(
            parse_request_line("GET /?code=abc&state=outro HTTP/1.1", "s1"),
            Callback::Ignored
        ));
    }

    #[test]
    fn reports_denied_consent() {
        let callback = parse_request_line(
            "GET /?error=access_denied&error_description=O+usu%C3%A1rio+cancelou&state=s1 HTTP/1.1",
            "s1",
        );
        assert!(matches!(callback, Callback::Denied(reason) if reason == "O usuário cancelou"));
    }

    #[test]
    fn page_escapes_html() {
        assert!(page("a", "<script>").contains("&lt;script&gt;"));
    }
}
