use thiserror::Error;

/// Erros de rede, de autenticação e do Graph.
#[derive(Debug, Error)]
pub enum GraphError {
    #[error("falha de rede: {0}")]
    Network(#[from] reqwest::Error),

    /// O refresh token expirou ou foi revogado: a conta precisa entrar de novo.
    #[error("a conta precisa entrar de novo ({0})")]
    ReauthenticationRequired(String),

    /// Resposta de erro do endpoint de tokens (`error` / `error_description`).
    #[error("o login falhou: {code}: {description}")]
    OAuth { code: String, description: String },

    /// O item pedido não existe (ex.: a pasta-base não foi criada nessa conta).
    #[error("não encontrado: {0}")]
    NotFound(String),

    /// O Graph continuou limitando as chamadas depois das novas tentativas.
    /// O link de download venceu: é preciso pedir outro.
    #[error("o link de download venceu")]
    DownloadExpired,

    /// O link do delta expirou (410): é preciso sincronizar tudo de novo.
    #[error("o OneDrive pediu uma sincronização completa")]
    ResyncRequired,

    #[error("o OneDrive está limitando as chamadas; tente de novo em instantes")]
    Throttled,

    #[error("erro do Graph ({status}): {code}: {message}")]
    Api {
        status: u16,
        code: String,
        message: String,
    },

    /// O login no navegador não terminou (cancelado, tempo esgotado ou resposta inválida).
    #[error("o login no navegador não terminou: {0}")]
    Login(String),

    #[error("erro de E/S: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, GraphError>;
