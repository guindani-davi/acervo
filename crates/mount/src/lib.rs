//! A pasta do Acervo no Explorer: uma *sync root* da Cloud Files API do Windows (a mesma do
//! OneDrive), com placeholders criados quando uma pasta é aberta e conteúdo baixado só no trecho
//! que o programa lê.
//!
//! Este crate é só a ligação com o Windows. O que listar e de onde baixar vem de um [`Backend`],
//! implementado pelo núcleo (`engine::mount_backend`). Fora do Windows, [`mount`] devolve
//! [`MountError::Unsupported`].

use std::ops::Range;
use std::path::PathBuf;

mod align;
#[cfg(windows)]
mod windows;

pub use align::{AlignedWriter, BLOCK, expand_range};

/// Um item de uma pasta, para virar placeholder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub is_folder: bool,
    pub size: u64,
    /// Última alteração, em segundos desde 1970 (UTC).
    pub modified_unix: Option<i64>,
    /// Identidade do item, devolvida em [`ReadRequest::blob`] (no máximo 4 KB).
    pub blob: Vec<u8>,
}

/// Um pedido de leitura de um arquivo.
#[derive(Debug, Clone)]
pub struct ReadRequest {
    pub blob: Vec<u8>,
    /// Caminho relativo à pasta do Acervo, com `/`.
    pub path: String,
    pub file_size: u64,
    /// O trecho a entregar, já alinhado (ver [`expand_range`]).
    pub range: Range<u64>,
    /// O trecho que o programa pediu de fato.
    pub required: Range<u64>,
    /// Nome do executável que pediu (ex.: `retroarch.exe`), se o Windows informou.
    pub process: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum BackendError {
    #[error("item não encontrado")]
    NotFound,
    #[error("o arquivo mudou na nuvem")]
    Changed,
    #[error("sem conexão: {0}")]
    Network(String),
    #[error("a conta precisa entrar de novo")]
    NeedsLogin,
    #[error("leitura cancelada")]
    Cancelled,
    #[error("{0}")]
    Other(String),
}

/// De onde vêm as pastas e os arquivos. As chamadas são bloqueantes: o Windows as faz em
/// threads próprias.
pub trait Backend: Send + Sync + 'static {
    /// Itens de uma pasta (`""` = a raiz do Acervo).
    fn list(&self, dir: &str) -> Result<Vec<Entry>, BackendError>;

    /// Entrega `request.range` em ordem, chamando `write` com pedaços consecutivos.
    fn read(
        &self,
        request: &ReadRequest,
        write: &mut dyn FnMut(&[u8]) -> Result<(), BackendError>,
    ) -> Result<(), BackendError>;
}

/// Como registrar a pasta.
#[derive(Debug, Clone)]
pub struct MountOptions {
    pub path: PathBuf,
    /// Nome no painel de navegação do Explorer.
    pub display_name: String,
    /// Ícone, no formato `C:\caminho\acervo.exe,0`.
    pub icon: String,
    pub version: String,
}

#[derive(Debug, thiserror::Error)]
pub enum MountError {
    #[error("a pasta sob demanda só existe no Windows")]
    Unsupported,
    #[error("a pasta {0} já existe, não está vazia e não é do Acervo")]
    PathInUse(PathBuf),
    #[error("a pasta {path} já está registrada por outro programa ({owner})")]
    OtherProvider { path: PathBuf, owner: String },
    #[error("{0}")]
    Windows(String),
}

/// Mantém a pasta conectada; ao ser descartado, desconecta (os placeholders continuam lá e voltam
/// a funcionar na próxima conexão).
pub struct MountHandle {
    /// Só existe para ser descartado junto com o handle.
    #[cfg(windows)]
    _connection: windows::Connected,
}

impl MountHandle {
    /// Faz o Windows pedir de novo o conteúdo das pastas já abertas (depois de uma
    /// sincronização). Devolve quantas pastas foram reativadas. Bloqueia enquanto percorre.
    pub fn refresh(&self) -> usize {
        #[cfg(windows)]
        {
            windows::refresh(&self._connection.root)
        }
        #[cfg(not(windows))]
        {
            0
        }
    }
}

impl std::fmt::Debug for MountHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MountHandle")
    }
}

/// Registra a pasta (se preciso) e conecta o backend. Fora do Windows, sempre `Unsupported`.
#[allow(unused_variables)]
pub fn mount(
    options: &MountOptions,
    backend: std::sync::Arc<dyn Backend>,
) -> Result<MountHandle, MountError> {
    #[cfg(windows)]
    {
        Ok(MountHandle {
            _connection: windows::connect(options, backend)?,
        })
    }
    #[cfg(not(windows))]
    {
        Err(MountError::Unsupported)
    }
}

/// Desfaz o registro. Arquivos que não estavam no computador somem; a pasta fica.
#[allow(unused_variables)]
pub fn unregister(path: &std::path::Path) -> Result<(), MountError> {
    #[cfg(windows)]
    {
        windows::unregister(path)
    }
    #[cfg(not(windows))]
    {
        Err(MountError::Unsupported)
    }
}
