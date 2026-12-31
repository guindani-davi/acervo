//! Por que uma operação da escrita não terminou.

use graph::GraphError;
use mount::MountError;

use crate::error::EngineError;
use crate::plan::FailureKind;

/// Por que uma operação não terminou.
#[derive(Debug)]
pub(super) enum Failure {
    /// Algum programa está com o arquivo aberto.
    InUse,
    /// Rede, limite do OneDrive, login: tentar de novo depois.
    Retry(String),
    /// Já existe um item com esse nome, ou o item mudou na nuvem desde a última leitura.
    Conflict(String),
    /// Não adianta repetir sem a pessoa mudar algo (sem espaço, item sumiu...).
    Permanent(String),
    /// A conta do item não está pronta (ressincronizando, sem pasta-base): espera, sem ser
    /// falha (A7).
    Waiting(String),
}

impl Failure {
    /// O tipo da falha, para [`crate::plan::op_failure`].
    pub(super) fn kind(&self) -> FailureKind {
        match self {
            Self::InUse => FailureKind::InUse,
            Self::Retry(_) => FailureKind::Retry,
            Self::Conflict(_) => FailureKind::Conflict,
            Self::Permanent(_) => FailureKind::Permanent,
            Self::Waiting(_) => FailureKind::Waiting,
        }
    }

    pub(super) fn message(&self) -> String {
        match self {
            Self::InUse => "o arquivo está em uso".into(),
            Self::Retry(message)
            | Self::Conflict(message)
            | Self::Permanent(message)
            | Self::Waiting(message) => message.clone(),
        }
    }

    /// A conta não está pronta.
    pub(super) fn waiting(account_id: &str) -> Self {
        Self::Waiting(format!(
            "esperando a conta {account_id} terminar de sincronizar"
        ))
    }
}

impl From<GraphError> for Failure {
    fn from(error: GraphError) -> Self {
        match error {
            GraphError::Conflict(_) => Self::Conflict(error.to_string()),
            GraphError::InsufficientStorage | GraphError::NotFound(_) => {
                Self::Permanent(error.to_string())
            }
            GraphError::Api { status, .. } if (400..500).contains(&status) && status != 429 => {
                Self::Permanent(error.to_string())
            }
            other => Self::Retry(other.to_string()),
        }
    }
}

impl From<EngineError> for Failure {
    fn from(error: EngineError) -> Self {
        match error {
            EngineError::Graph(error) => error.into(),
            EngineError::NeedsLogin => Self::Retry("a conta precisa entrar de novo".into()),
            // Erro do índice não passa repetindo (30/12: um renomear tentou por horas): só o
            // banco ocupado por outro processo (a linha de comando) é passageiro.
            EngineError::Index(message)
                if !message.contains("locked") && !message.contains("busy") =>
            {
                Self::Permanent(EngineError::Index(message).to_string())
            }
            other => Self::Retry(other.to_string()),
        }
    }
}

impl From<MountError> for Failure {
    fn from(error: MountError) -> Self {
        match error {
            MountError::InUse => Self::InUse,
            other => Self::Retry(other.to_string()),
        }
    }
}

impl From<std::io::Error> for Failure {
    fn from(error: std::io::Error) -> Self {
        // Compartilhamento negado: alguém está gravando.
        if matches!(error.raw_os_error(), Some(32 | 33)) {
            Self::InUse
        } else {
            Self::Retry(error.to_string())
        }
    }
}

pub(super) type Outcome = Result<(), Failure>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graph_errors_become_retry_or_permanent() {
        assert!(matches!(
            Failure::from(GraphError::InsufficientStorage),
            Failure::Permanent(_)
        ));
        assert!(matches!(
            Failure::from(GraphError::Conflict("x".into())),
            Failure::Conflict(_)
        ));
        assert!(matches!(
            Failure::from(GraphError::Throttled),
            Failure::Retry(_)
        ));
        assert!(matches!(
            Failure::from(GraphError::Api {
                status: 500,
                code: String::new(),
                message: String::new()
            }),
            Failure::Retry(_)
        ));
    }

    #[test]
    fn index_errors_are_not_retried_forever() {
        let unique = EngineError::Index("UNIQUE constraint failed: synced.path_key".into());
        assert!(matches!(Failure::from(unique), Failure::Permanent(_)));
        let busy = EngineError::Index("database is locked".into());
        assert!(matches!(Failure::from(busy), Failure::Retry(_)));
    }
}
