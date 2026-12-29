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
mod inflight;
#[cfg(windows)]
mod local;
mod local_only;
mod readahead;
#[cfg(windows)]
mod windows;

pub use align::{AlignedWriter, BLOCK, expand_range};
pub use inflight::{Inflight, Served, Transfer};
pub use local_only::LocalOnlyFile;
pub use readahead::ReadAhead;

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
    /// O Acervo não aceita a operação (o Explorer mostra um erro).
    #[error("{0}")]
    Refused(String),
    #[error("{0}")]
    Other(String),
}

/// Um item que já existe no disco, dentro da pasta do Acervo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalItem {
    pub name: String,
    pub is_folder: bool,
    /// Tamanho lógico (o do arquivo na nuvem, para placeholders).
    pub size: u64,
    /// Segundos desde 1970 (UTC).
    pub modified_unix: Option<i64>,
    /// Último acesso registrado pelo Windows, se o volume registra.
    pub accessed_unix: Option<i64>,
    /// `None`: arquivo ou pasta comum, criado por algum programa. O Acervo nunca mexe neles.
    pub placeholder: Option<PlaceholderState>,
}

/// O que o Windows sabe de um placeholder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaceholderState {
    pub blob: Vec<u8>,
    /// Bytes do conteúdo que estão de fato no disco.
    pub on_disk: u64,
    pub pin: Pin,
    /// Falso quando o arquivo foi alterado no computador.
    pub in_sync: bool,
}

/// "Sempre manter neste dispositivo" (`Pinned`) e "Liberar espaço" (`Unpinned`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pin {
    Unspecified,
    Pinned,
    Unpinned,
}

/// Para onde um programa está levando um placeholder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenameTarget {
    /// Outro lugar dentro da pasta do Acervo (caminho relativo, com `/`).
    Inside(String),
    /// A Lixeira do Windows: é assim que o Explorer apaga.
    RecycleBin,
    /// Fora da pasta do Acervo.
    Outside,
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

    /// Algo mudou no disco (criado, gravado, renomeado ou atributos). Chamado na thread que
    /// observa a pasta: só deve anotar e voltar.
    fn local_changed(&self, _path: &str) {}

    /// Um programa quer apagar um placeholder. `Ok` deixa o Windows apagar.
    fn delete_requested(
        &self,
        _path: &str,
        _is_folder: bool,
        _blob: &[u8],
    ) -> Result<(), BackendError> {
        Err(BackendError::Refused(
            "a pasta do Acervo é só leitura".into(),
        ))
    }

    /// Um programa quer renomear ou mover um placeholder. `Ok` deixa o Windows fazer.
    fn rename_requested(
        &self,
        _from: &str,
        _to: &RenameTarget,
        _is_folder: bool,
        _blob: &[u8],
    ) -> Result<(), BackendError> {
        Err(BackendError::Refused(
            "a pasta do Acervo é só leitura".into(),
        ))
    }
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
    /// A pasta já foi do Acervo (o registro foi desfeito, por exemplo ao desinstalar): pode
    /// ter arquivos e ser registrada de novo.
    pub was_ours: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum MountError {
    #[error("a pasta sob demanda só existe no Windows")]
    Unsupported,
    #[error("a pasta {0} já existe, não está vazia e não é do Acervo")]
    PathInUse(PathBuf),
    #[error("a pasta {path} já está registrada por outro programa ({owner})")]
    OtherProvider { path: PathBuf, owner: String },
    /// Algum programa está com o arquivo aberto; tentar de novo depois.
    #[error("o arquivo está em uso")]
    InUse,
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

    /// Itens que já existem no disco numa pasta do Acervo (`""` = raiz), sem baixar nada.
    /// Pasta que ainda não existe no disco devolve lista vazia.
    pub fn scan(&self, dir: &str) -> Result<Vec<LocalItem>, MountError> {
        #[cfg(windows)]
        {
            local::scan(&self.path(dir))
        }
        #[cfg(not(windows))]
        {
            let _ = dir;
            Err(MountError::Unsupported)
        }
    }

    /// Apaga um placeholder (arquivo, ou pasta já vazia). Nunca apaga arquivo comum.
    pub fn remove(&self, path: &str) -> Result<(), MountError> {
        #[cfg(windows)]
        {
            local::remove(&self.path(path))
        }
        #[cfg(not(windows))]
        {
            let _ = path;
            Err(MountError::Unsupported)
        }
    }

    /// O arquivo mudou na nuvem: atualiza tamanho, data e identidade, e libera a cópia local.
    pub fn replace(&self, path: &str, entry: &Entry) -> Result<(), MountError> {
        #[cfg(windows)]
        {
            let full = self.path(path);
            if local::replace(&full, entry)? {
                // Estava fixado: baixa a versão nova.
                self._connection.pins.pin(full);
            }
            Ok(())
        }
        #[cfg(not(windows))]
        {
            let _ = (path, entry);
            Err(MountError::Unsupported)
        }
    }

    /// Libera a cópia local de um arquivo (limite do cache). Devolve quantos bytes saíram.
    pub fn dehydrate(&self, path: &str) -> Result<u64, MountError> {
        #[cfg(windows)]
        {
            local::dehydrate(&self.path(path))
        }
        #[cfg(not(windows))]
        {
            let _ = path;
            Err(MountError::Unsupported)
        }
    }

    /// "Sempre manter neste dispositivo": baixa tudo em segundo plano, um arquivo por vez.
    pub fn pin(&self, path: &str) {
        #[cfg(windows)]
        self._connection.pins.pin(self.path(path));
        #[cfg(not(windows))]
        let _ = path;
    }

    /// "Liberar espaço": apaga as cópias locais em segundo plano.
    pub fn free(&self, path: &str) {
        #[cfg(windows)]
        self._connection.pins.free(self.path(path));
        #[cfg(not(windows))]
        let _ = path;
    }

    /// O estado de um item no disco; `None` se não existe.
    pub fn inspect(&self, path: &str) -> Result<Option<LocalItem>, MountError> {
        #[cfg(windows)]
        {
            local::inspect(&self.path(path))
        }
        #[cfg(not(windows))]
        {
            let _ = path;
            Err(MountError::Unsupported)
        }
    }

    /// Abre um arquivo para enviar à nuvem, sem deixar outro programa gravar enquanto isso.
    /// Se algum programa estiver gravando, devolve [`MountError::InUse`].
    pub fn open_stable(&self, path: &str) -> Result<std::fs::File, MountError> {
        #[cfg(windows)]
        {
            local::open_stable(&self.path(path))
        }
        #[cfg(not(windows))]
        {
            let _ = path;
            Err(MountError::Unsupported)
        }
    }

    /// Abre um arquivo para ler só o que já está no disco (conferir o hash): um trecho que falta
    /// dá erro de leitura em vez de baixar. Como [`Self::open_stable`], recusa se alguém grava.
    pub fn open_local_only(&self, path: &str) -> Result<LocalOnlyFile, MountError> {
        #[cfg(windows)]
        {
            LocalOnlyFile::open(path, || local::open_stable(&self.path(path)))
        }
        #[cfg(not(windows))]
        {
            let _ = path;
            Err(MountError::Unsupported)
        }
    }

    /// Um arquivo ou pasta comum acabou de ir para a nuvem: vira placeholder ligado ao item,
    /// sincronizado e com o conteúdo ainda no disco. `entry.modified_unix` vira a data do
    /// arquivo (a da nuvem), para o delta não achar que mudou.
    pub fn convert(&self, path: &str, entry: &Entry) -> Result<(), MountError> {
        #[cfg(windows)]
        {
            local::convert(&self.path(path), entry)
        }
        #[cfg(not(windows))]
        {
            let _ = (path, entry);
            Err(MountError::Unsupported)
        }
    }

    /// Um arquivo comum foi enviado, mas mudou durante o envio: vira placeholder ligado ao item e
    /// fica "alterado no computador", para subir de novo.
    pub fn adopt(&self, path: &str, blob: &[u8]) -> Result<(), MountError> {
        #[cfg(windows)]
        {
            local::adopt(&self.path(path), blob)
        }
        #[cfg(not(windows))]
        {
            let _ = (path, blob);
            Err(MountError::Unsupported)
        }
    }

    /// Um placeholder acabou de ser enviado ou renomeado na nuvem: grava a identidade e a data
    /// novas e marca como sincronizado, sem liberar o conteúdo.
    pub fn mark_synced(&self, path: &str, entry: &Entry) -> Result<(), MountError> {
        #[cfg(windows)]
        {
            local::mark_synced(&self.path(path), entry)
        }
        #[cfg(not(windows))]
        {
            let _ = (path, entry);
            Err(MountError::Unsupported)
        }
    }

    /// Renomeia no disco pelo próprio app (o Windows não pede aprovação ao provedor).
    pub fn rename_local(&self, from: &str, to: &str) -> Result<(), MountError> {
        #[cfg(windows)]
        {
            std::fs::rename(self.path(from), self.path(to))
                .map_err(|error| MountError::Windows(error.to_string()))
        }
        #[cfg(not(windows))]
        {
            let _ = (from, to);
            Err(MountError::Unsupported)
        }
    }

    /// Faz o Windows pedir de novo o conteúdo de uma pasta (para um item restaurado aparecer).
    pub fn refresh_dir(&self, dir: &str) {
        #[cfg(windows)]
        if let Err(error) = windows::enable_population(&self.path(dir)) {
            tracing::debug!(pasta = dir, %error, "não reativou a pasta");
        }
        #[cfg(not(windows))]
        let _ = dir;
    }

    #[cfg(windows)]
    fn path(&self, relative: &str) -> PathBuf {
        relative
            .split('/')
            .filter(|part| !part.is_empty())
            .fold(self._connection.root.clone(), |path, part| path.join(part))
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

/// Como [`MountHandle::scan`], sem precisar da pasta conectada (para a CLI).
#[allow(unused_variables)]
pub fn scan_path(dir: &std::path::Path) -> Result<Vec<LocalItem>, MountError> {
    #[cfg(windows)]
    {
        local::scan(dir)
    }
    #[cfg(not(windows))]
    {
        Err(MountError::Unsupported)
    }
}

/// Marca um item como fixado ou "liberar espaço", como o menu do Explorer. Quem baixa ou libera é
/// o app, que precisa estar aberto.
#[allow(unused_variables)]
pub fn set_pin(path: &std::path::Path, pin: Pin) -> Result<(), MountError> {
    #[cfg(windows)]
    {
        local::set_pin_state(path, pin)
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
