//! Tipos que a interface recebe. `cargo test` exporta cada um para
//! `ui/src/app/core/ipc/bindings/` (ver `.cargo/config.toml`).

use serde::Serialize;
use ts_rs::TS;

/// Uma conta conectada, como aparece na tela Contas.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AccountSummary {
    pub id: String,
    pub email: String,
    pub display_name: Option<String>,
    /// Pasta na raiz do OneDrive que entra no acervo.
    pub base_folder: String,
    pub status: AccountStatus,
    /// Espaço da conta; ausente quando não deu para consultar.
    pub quota: Option<QuotaInfo>,
}

/// Situação da conta na última consulta.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export)]
pub enum AccountStatus {
    Ready,
    /// O refresh token expirou ou foi revogado.
    NeedsLogin,
    /// Não deu para falar com o OneDrive (rede, limite de chamadas, erro do serviço).
    Unavailable {
        message: String,
    },
}

/// Espaço em bytes.
#[derive(Debug, Clone, Copy, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct QuotaInfo {
    #[ts(type = "number")]
    pub total: u64,
    #[ts(type = "number")]
    pub used: u64,
    #[ts(type = "number")]
    pub remaining: u64,
}

impl From<graph::Quota> for QuotaInfo {
    fn from(quota: graph::Quota) -> Self {
        Self {
            total: quota.total,
            used: quota.used,
            remaining: quota.remaining,
        }
    }
}

/// Conteúdo de uma pasta de uma conta, relativo à pasta-base.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct FolderListing {
    pub account_id: String,
    /// Caminho relativo à pasta-base (`""` = a própria pasta-base).
    pub path: String,
    pub entries: Vec<FolderEntry>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct FolderEntry {
    pub id: String,
    pub name: String,
    pub is_folder: bool,
    /// Tamanho em bytes (para pastas, o total do conteúdo).
    #[ts(type = "number")]
    pub size: u64,
    /// Itens dentro da pasta; `null` para arquivos.
    #[ts(type = "number | null")]
    pub child_count: Option<u64>,
    /// Data ISO 8601 da última alteração.
    pub modified_at: Option<String>,
}

impl From<graph::DriveItem> for FolderEntry {
    fn from(item: graph::DriveItem) -> Self {
        Self {
            is_folder: item.is_folder(),
            child_count: item.folder.map(|folder| folder.child_count),
            id: item.id,
            name: item.name,
            size: item.size,
            modified_at: item.last_modified_date_time,
        }
    }
}

/// Erro devolvido pelos commands: `code` estável para a lógica, `message` para a pessoa.
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct CommandError {
    pub code: String,
    pub message: String,
}

impl From<crate::EngineError> for CommandError {
    fn from(error: crate::EngineError) -> Self {
        Self {
            code: error.code().to_owned(),
            message: error.to_string(),
        }
    }
}
