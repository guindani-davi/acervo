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

// ---- Fase 1: sincronização e acervo unificado ----

/// Sincronização de uma conta, como aparece no Início.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SyncStatus {
    pub account_id: String,
    pub email: String,
    pub state: SyncState,
    /// Fim da última sincronização completa, em milissegundos desde 1970.
    #[ts(type = "number | null")]
    pub last_sync_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export)]
pub enum SyncState {
    Idle,
    /// Lendo as mudanças do OneDrive; `items_seen` conta os itens recebidos até agora.
    /// `resync`: a listagem completa recomeçou (o OneDrive pediu, ou a pasta-base foi recriada);
    /// até o fim, os arquivos desta conta ficam como estavam.
    Syncing {
        #[serde(rename = "itemsSeen")]
        #[ts(type = "number", rename = "itemsSeen")]
        items_seen: u64,
        resync: bool,
    },
    NeedsLogin,
    /// A pasta-base não existe na conta. Os arquivos da conta ficam na pasta, mas nada é
    /// enviado nem apagado nela. `moved_to`: o caminho novo, quando a pasta só mudou de nome ou
    /// de lugar no OneDrive.
    BaseMissing {
        #[serde(rename = "movedTo")]
        #[ts(rename = "movedTo")]
        moved_to: Option<String>,
    },
    Error {
        message: String,
    },
}

/// Uma conta, para a interface ligar IDs a e-mails e cores (a ordem é a das contas).
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AccountRef {
    pub id: String,
    pub email: String,
}

/// Um item da árvore unificada. Pastas com o mesmo caminho em várias contas viram uma entrada
/// só, com todas as contas em `accounts`.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct LibraryEntry {
    pub name: String,
    /// Caminho relativo ao acervo.
    pub path: String,
    pub is_folder: bool,
    #[ts(type = "number")]
    pub size: u64,
    pub modified_at: Option<String>,
    pub accounts: Vec<String>,
    /// O mesmo caminho existe como arquivo em mais de uma conta.
    pub collision: bool,
    /// O que está no computador. `null` quando a pasta do Acervo não está ativa, e em pastas
    /// que não estão fixadas.
    pub local: Option<LocalState>,
}

/// Quanto de um item está no computador.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export)]
pub enum LocalState {
    /// Só na nuvem: abre baixando.
    Cloud,
    /// Parte do arquivo já foi baixada (o que algum programa leu).
    Partial {
        #[ts(type = "number")]
        bytes: u64,
    },
    /// Inteiro no computador, sujeito ao limite do cache.
    Local,
    /// "Sempre manter neste dispositivo".
    Pinned,
}

/// Uso do cache local, para o Início.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CacheStatus {
    /// A pasta do Acervo está ativa (fora dela não há cache).
    pub active: bool,
    /// O que conta para o limite (arquivos não fixados).
    #[ts(type = "number")]
    pub used: u64,
    #[ts(type = "number")]
    pub pinned: u64,
    #[ts(type = "number")]
    pub limit: u64,
    /// Arquivos com algum conteúdo no computador.
    #[ts(type = "number")]
    pub files: u64,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct LibraryListing {
    pub path: String,
    pub entries: Vec<LibraryEntry>,
    pub accounts: Vec<AccountRef>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SearchResults {
    pub query: String,
    pub entries: Vec<LibraryEntry>,
    /// Havia mais resultados que o limite.
    pub truncated: bool,
    pub accounts: Vec<AccountRef>,
}

/// Um caminho que existe em mais de uma conta, com o que cada uma tem nele.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Collision {
    pub path: String,
    pub items: Vec<CollisionItem>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CollisionItem {
    pub account_id: String,
    pub path: String,
    pub is_folder: bool,
    #[ts(type = "number")]
    pub size: u64,
    pub modified_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CollisionReport {
    pub collisions: Vec<Collision>,
    pub accounts: Vec<AccountRef>,
}

/// Números do índice, para o Início.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct LibraryOverview {
    #[ts(type = "number")]
    pub files: u64,
    #[ts(type = "number")]
    pub folders: u64,
    #[ts(type = "number")]
    pub size: u64,
    #[ts(type = "number")]
    pub collisions: u64,
    pub accounts: Vec<AccountOverview>,
}

/// Números de uma conta no índice, com quantos arquivos trouxeram cada hash.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AccountOverview {
    pub account_id: String,
    pub email: String,
    #[ts(type = "number")]
    pub files: u64,
    #[ts(type = "number")]
    pub folders: u64,
    #[ts(type = "number")]
    pub size: u64,
    #[ts(type = "number")]
    pub with_crc32: u64,
    #[ts(type = "number")]
    pub with_sha1: u64,
    #[ts(type = "number")]
    pub with_quick_xor: u64,
}

/// Preferências editáveis em Configurações.
#[derive(Debug, Clone, Serialize, serde::Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Settings {
    pub sync_interval_minutes: u32,
    /// Limite do cache local, em GB.
    pub cache_limit_gb: u32,
    /// Padrões de arquivos que ficam só no computador (um por item, com `*` e `?`).
    #[serde(default)]
    pub ignore: Vec<String>,
    /// Abre o Acervo na bandeja quando o Windows inicia.
    #[serde(default = "yes")]
    pub start_with_windows: bool,
}

fn yes() -> bool {
    true
}

// ---- Fase 2: pasta no Explorer e atividade ----

/// A pasta do Acervo no Windows.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export)]
pub enum MountStatus {
    /// Ainda não tentou (logo ao abrir).
    Off,
    Active {
        path: String,
    },
    /// Fora do Windows.
    Unsupported,
    Error {
        path: String,
        message: String,
    },
}

/// Baixando da nuvem (leitura de um programa) ou enviando (escrita).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum TransferDirection {
    Download,
    Upload,
}

/// Um download feito para atender a leitura de um programa, ou um envio para a nuvem.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Transfer {
    #[ts(type = "number")]
    pub id: u64,
    pub direction: TransferDirection,
    /// Caminho relativo à pasta do Acervo.
    pub path: String,
    pub account_id: String,
    /// Executável que leu (ex.: `retroarch.exe`).
    pub process: Option<String>,
    /// Trecho baixado, fim exclusivo.
    #[ts(type = "number")]
    pub start: u64,
    #[ts(type = "number")]
    pub end: u64,
    #[ts(type = "number")]
    pub file_size: u64,
    #[ts(type = "number")]
    pub bytes_done: u64,
    /// Milissegundos desde 1970.
    #[ts(type = "number")]
    pub started_at: i64,
    #[ts(type = "number | null")]
    pub finished_at: Option<i64>,
    pub error: Option<String>,
}

/// Quanto cada programa baixou desde que o app abriu.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ProcessUsage {
    pub name: String,
    #[ts(type = "number")]
    pub bytes: u64,
    #[ts(type = "number")]
    pub reads: u64,
    /// Arquivos diferentes lidos.
    #[ts(type = "number")]
    pub files: u64,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ActivitySnapshot {
    pub active: Vec<Transfer>,
    /// Os últimos terminados, do mais novo para o mais antigo.
    pub recent: Vec<Transfer>,
    pub processes: Vec<ProcessUsage>,
    #[ts(type = "number")]
    pub total_bytes: u64,
    pub accounts: Vec<AccountRef>,
}

// ---- Fase 4: escrita ----

/// Exclusões feitas juntas que passaram do limite e esperam confirmação.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HeldDelete {
    #[ts(type = "number")]
    pub id: i64,
    pub path: String,
    pub is_folder: bool,
    /// Arquivos que saem da nuvem (numa pasta, tudo dentro dela).
    #[ts(type = "number")]
    pub files: u64,
    #[ts(type = "number")]
    pub bytes: u64,
}

/// Algo que não foi para a nuvem.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WriteProblem {
    pub path: String,
    pub message: String,
    /// Milissegundos desde 1970.
    #[ts(type = "number")]
    pub at: i64,
}

/// O andamento da escrita: o que falta enviar, o que espera confirmação e o que falhou.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WriteStatus {
    /// A pasta está conectada e a escrita está ligada.
    pub active: bool,
    /// Arquivos e operações esperando a vez.
    #[ts(type = "number")]
    pub pending: u64,
    /// O que está sendo enviado agora.
    pub current: Option<String>,
    pub held: Vec<HeldDelete>,
    /// Problemas recentes, do mais novo para o mais antigo.
    pub problems: Vec<WriteProblem>,
}
