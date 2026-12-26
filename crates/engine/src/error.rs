use graph::GraphError;
use thiserror::Error;

/// Erros do núcleo. A mensagem vai para a interface como está, por isso é em português e sem
/// detalhes técnicos que a pessoa não consiga usar.
#[derive(Debug, Error)]
pub enum EngineError {
    #[error("conta não encontrada")]
    AccountNotFound,

    #[error("esta conta precisa entrar de novo")]
    NeedsLogin,

    #[error("a pasta {0} não existe nesta conta")]
    FolderNotFound(String),

    #[error("já existe um login em andamento")]
    LoginInProgress,

    #[error("login cancelado")]
    LoginCancelled,

    #[error("{0}")]
    Graph(GraphError),

    #[error("não foi possível acessar o cofre de credenciais do sistema: {0}")]
    Credentials(String),

    #[error("não foi possível ler ou gravar a configuração: {0}")]
    Config(String),

    #[error("erro no índice local: {0}")]
    Index(String),

    #[error("a pasta {0} não existe no acervo")]
    PathNotFound(String),

    #[error("a pasta do Acervo não está conectada")]
    MountInactive,
}

impl EngineError {
    /// Código estável para a interface decidir o que mostrar (ex.: botão "Entrar de novo").
    pub fn code(&self) -> &'static str {
        match self {
            Self::AccountNotFound => "account_not_found",
            Self::NeedsLogin => "needs_login",
            Self::FolderNotFound(_) => "folder_not_found",
            Self::LoginInProgress => "login_in_progress",
            Self::LoginCancelled => "login_cancelled",
            Self::Graph(GraphError::Network(_)) => "offline",
            Self::Graph(GraphError::Throttled) => "throttled",
            Self::Graph(_) => "graph",
            Self::Credentials(_) => "credentials",
            Self::Config(_) => "config",
            Self::Index(_) => "index",
            Self::PathNotFound(_) => "path_not_found",
            Self::MountInactive => "mount_inactive",
        }
    }
}

impl From<GraphError> for EngineError {
    fn from(error: GraphError) -> Self {
        match error {
            GraphError::ReauthenticationRequired(_) => Self::NeedsLogin,
            GraphError::NotFound(path) => Self::FolderNotFound(path),
            other => Self::Graph(other),
        }
    }
}

pub type Result<T> = std::result::Result<T, EngineError>;
