//! Operações nos itens que já estão no disco: varrer, apagar, atualizar, liberar e fixar.
//!
//! Tudo aqui abre os arquivos sem acesso a dados, para não disparar download, e só mexe em
//! placeholders: arquivos comuns criados por programas (o `.srm` do RetroArch, um `.nsp`
//! descomprimido) nunca são apagados nem sobrescritos.

use std::collections::HashSet;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::SystemTime;

use cloud_filter::placeholder::{ConvertOptions, PinOptions, PinState, Placeholder, UpdateOptions};
use cloud_filter::placeholder_create_info::{BatchCreate, PlaceholderCreateInfo};

use crate::windows::{metadata, placeholder, windows_error};
use crate::{Backend, Entry, LocalItem, MountError, Pin, PlaceholderState};

const FILE_READ_ATTRIBUTES: u32 = 0x80;
const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
/// Abre pastas também.
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const SHARE_ALL: u32 = 0x7;

/// Erros do Windows que querem dizer "alguém está com o arquivo aberto": compartilhamento,
/// trava, oplock negado, arquivo de nuvem em uso, pedido abortado, oplock que seria quebrado.
const IN_USE: [i32; 6] = [32, 33, 300, 380, 391, 801];

/// Tentativas quando o arquivo está em uso. Logo depois de um download, o indexador do Windows
/// costuma abrir o arquivo por alguns segundos.
const BUSY_ATTEMPTS: u32 = 5;

/// Repete `action` enquanto o arquivo estiver em uso, esperando 1 s, 2 s, 3 s...
fn retry_busy<T>(mut action: impl FnMut() -> Result<T, MountError>) -> Result<T, MountError> {
    let mut attempt = 1;
    loop {
        match action() {
            Err(MountError::InUse) if attempt < BUSY_ATTEMPTS => {
                std::thread::sleep(std::time::Duration::from_secs(attempt.into()));
                attempt += 1;
            }
            other => return other,
        }
    }
}

fn io_error(error: std::io::Error) -> MountError {
    match error.raw_os_error() {
        Some(code) if IN_USE.contains(&code) => MountError::InUse,
        _ => windows_error(error),
    }
}

/// Erros da crate `windows` viram `io::Error` com o código do Win32.
fn win_error(error: impl Into<std::io::Error>) -> MountError {
    io_error(error.into())
}

/// Abre só para ler atributos (não baixa nada).
fn open_attributes(path: &Path, write: bool) -> std::io::Result<std::fs::File> {
    let access = FILE_READ_ATTRIBUTES | if write { FILE_WRITE_ATTRIBUTES } else { 0 };
    std::fs::OpenOptions::new()
        .access_mode(access)
        .share_mode(SHARE_ALL)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn RtlSetProcessPlaceholderCompatibilityMode(mode: i8) -> i8;
}

/// Por padrão o Windows disfarça placeholders para o processo: eles parecem arquivos comuns, sem
/// reparse point, e `CfGetPlaceholderInfo` responde "não é arquivo de nuvem". Este processo
/// precisa vê-los como são (como o Explorer vê).
fn expose_placeholders() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        const PHCM_EXPOSE_PLACEHOLDERS: i8 = 2;
        // SAFETY: só muda um modo do próprio processo; o retorno é o modo anterior (ou erro).
        let previous =
            unsafe { RtlSetProcessPlaceholderCompatibilityMode(PHCM_EXPOSE_PLACEHOLDERS) };
        if previous < 0 {
            tracing::warn!(
                codigo = previous,
                "não deu para ver os placeholders como são"
            );
        }
    });
}

/// O estado de placeholder de um caminho; `None` se for arquivo ou pasta comum.
pub(crate) fn state(path: &Path) -> Result<Option<PlaceholderState>, MountError> {
    expose_placeholders();
    let file = open_attributes(path, false).map_err(io_error)?;
    let info = Placeholder::from(file).info().map_err(win_error)?;
    Ok(info.map(|info| PlaceholderState {
        blob: info.blob().to_vec(),
        on_disk: info.on_disk_data_size().max(0) as u64,
        pin: match info.pin_state() {
            PinState::Pinned => Pin::Pinned,
            PinState::Unpinned => Pin::Unpinned,
            _ => Pin::Unspecified,
        },
        in_sync: info.is_in_sync(),
    }))
}

fn unix(time: std::io::Result<SystemTime>) -> Option<i64> {
    time.ok()?
        .duration_since(SystemTime::UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_secs() as i64)
}

pub(crate) fn scan(dir: &Path) -> Result<Vec<LocalItem>, MountError> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(io_error(error)),
    };
    let mut items = Vec::new();
    for entry in entries.flatten() {
        // Os dados vêm da própria listagem da pasta, sem abrir o arquivo.
        let Ok(meta) = entry.metadata() else { continue };
        let path = entry.path();
        // Não dá para filtrar pelo atributo de reparse point: o Windows o esconde dos programas
        // comuns, e um placeholder já baixado parece arquivo comum. Na dúvida, "não é
        // placeholder", que é o lado seguro (nada é apagado).
        let placeholder = state(&path).unwrap_or_else(|error| {
            tracing::debug!(caminho = %path.display(), %error, "não leu o estado do placeholder");
            None
        });
        items.push(LocalItem {
            name: entry.file_name().to_string_lossy().into_owned(),
            is_folder: meta.is_dir(),
            size: if meta.is_dir() { 0 } else { meta.len() },
            modified_unix: unix(meta.modified()),
            accessed_unix: unix(meta.accessed()),
            placeholder,
        });
    }
    Ok(items)
}

pub(crate) fn remove(path: &Path) -> Result<(), MountError> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(io_error(error)),
    };
    if state(path)?.is_none() {
        return Err(MountError::Windows(format!(
            "{} não é um placeholder do Acervo",
            path.display()
        )));
    }
    if meta.is_dir() {
        std::fs::remove_dir(path)
    } else {
        std::fs::remove_file(path)
    }
    .map_err(io_error)
}

/// O estado de um item no disco; `None` se não existe.
pub(crate) fn inspect(path: &Path) -> Result<Option<LocalItem>, MountError> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_error(error)),
    };
    let placeholder = match state(path) {
        Ok(state) => state,
        Err(MountError::InUse) => return Err(MountError::InUse),
        Err(error) => {
            tracing::debug!(caminho = %path.display(), %error, "não leu o estado do placeholder");
            None
        }
    };
    Ok(Some(LocalItem {
        name: path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
        is_folder: meta.is_dir(),
        size: if meta.is_dir() { 0 } else { meta.len() },
        modified_unix: unix(meta.modified()),
        accessed_unix: unix(meta.accessed()),
        placeholder,
    }))
}

const GENERIC_READ: u32 = 0x8000_0000;
const FILE_WRITE_DATA: u32 = 0x2;
const SHARE_READ: u32 = 0x1;

/// Abre para ler, deixando outros programas só lerem: se alguém estiver gravando, o Windows
/// recusa (em uso), e ninguém grava enquanto o arquivo estiver aberto aqui.
pub(crate) fn open_stable(path: &Path) -> Result<std::fs::File, MountError> {
    std::fs::OpenOptions::new()
        .access_mode(GENERIC_READ)
        .share_mode(SHARE_READ)
        .open(path)
        .map_err(io_error)
}

/// Abre um item para mudar o estado de placeholder (arquivo ou pasta).
fn open_for_update(path: &Path) -> Result<Placeholder, MountError> {
    let file = std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES | FILE_WRITE_DATA)
        .share_mode(SHARE_ALL)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .map_err(io_error)?;
    Ok(Placeholder::from(file))
}

pub(crate) fn convert(path: &Path, entry: &Entry) -> Result<(), MountError> {
    if state(path)?.is_some() {
        // Já é placeholder (outra passada converteu): só atualiza.
        return mark_synced(path, entry);
    }
    let mut handle = open_for_update(path)?;
    handle
        .convert_to_placeholder(
            ConvertOptions::default()
                .blob(entry.blob.clone())
                .mark_in_sync(),
            None,
        )
        .map_err(win_error)?;
    if entry.is_folder {
        return Ok(());
    }
    // A data da nuvem, para o delta não achar que o arquivo mudou.
    handle
        .update(
            UpdateOptions::default()
                .metadata(metadata(entry))
                .mark_in_sync(),
            None,
        )
        .map(drop)
        .map_err(win_error)
}

/// Vira placeholder ligado ao item, mas continua "alterado no computador" (o conteúdo mudou
/// durante o envio e precisa subir de novo).
pub(crate) fn adopt(path: &Path, blob: &[u8]) -> Result<(), MountError> {
    if state(path)?.is_some() {
        return Ok(());
    }
    open_for_update(path)?
        .convert_to_placeholder(ConvertOptions::default().blob(blob.to_vec()), None)
        .map(drop)
        .map_err(win_error)
}

pub(crate) fn mark_synced(path: &Path, entry: &Entry) -> Result<(), MountError> {
    let mut handle = open_for_update(path)?;
    handle
        .update(
            UpdateOptions::default()
                .metadata(metadata(entry))
                .blob(&entry.blob)
                .mark_in_sync(),
            None,
        )
        .map(drop)
        .map_err(win_error)
}

/// Abre com exclusividade (exigido para liberar a cópia local).
fn open_exclusive(path: &Path) -> Result<Placeholder, MountError> {
    Placeholder::options()
        .exclusive()
        .write_access()
        .open(path)
        .map_err(win_error)
}

fn set_pin(path: &Path, pin: PinState) -> Result<(), MountError> {
    let file = open_attributes(path, true).map_err(io_error)?;
    Placeholder::from(file)
        .mark_pin(pin, PinOptions::default())
        .map(drop)
        .map_err(win_error)
}

pub(crate) fn set_pin_state(path: &Path, pin: Pin) -> Result<(), MountError> {
    set_pin(
        path,
        match pin {
            Pin::Pinned => PinState::Pinned,
            Pin::Unpinned => PinState::Unpinned,
            Pin::Unspecified => PinState::Unspecified,
        },
    )
}

/// Devolve se o arquivo estava fixado (aí ele precisa ser baixado de novo).
pub(crate) fn replace(path: &Path, entry: &Entry) -> Result<bool, MountError> {
    let Some(before) = state(path)? else {
        return Err(MountError::Windows(format!(
            "{} não é um placeholder do Acervo",
            path.display()
        )));
    };
    let pinned = before.pin == Pin::Pinned;
    if pinned {
        // O Windows recusa liberar um arquivo fixado.
        set_pin(path, PinState::Unspecified)?;
    }
    let result = open_exclusive(path).and_then(|mut handle| {
        handle
            .update(
                UpdateOptions::default()
                    .metadata(metadata(entry))
                    .blob(&entry.blob)
                    .mark_in_sync()
                    .dehydrate(),
                None,
            )
            .map(drop)
            .map_err(win_error)
    });
    if pinned {
        let _ = set_pin(path, PinState::Pinned);
    }
    result.map(|()| pinned)
}

pub(crate) fn dehydrate(path: &Path) -> Result<u64, MountError> {
    let Some(before) = state(path)? else {
        return Ok(0);
    };
    if before.on_disk == 0 {
        return Ok(0);
    }
    if before.pin == Pin::Pinned {
        return Err(MountError::Windows("arquivo fixado".into()));
    }
    // Alterado no computador e ainda não enviado: liberar jogaria fora a única cópia. O Windows
    // também recusa, mas o app não depende disso.
    if !before.in_sync {
        return Err(MountError::Windows(
            "alterado no computador e ainda não enviado".into(),
        ));
    }
    let mut handle = open_exclusive(path)?;
    handle
        .update(UpdateOptions::default().dehydrate(), None)
        .map_err(win_error)?;
    Ok(before.on_disk)
}

/// Trabalho de fixar/liberar, feito numa thread só, em ordem.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Job {
    Pin(PathBuf),
    Free(PathBuf),
}

/// A fila de fixar e liberar. A thread termina quando a fila é descartada.
pub(crate) struct Pins {
    sender: mpsc::Sender<Job>,
    queued: Arc<Mutex<HashSet<Job>>>,
}

impl Pins {
    pub(crate) fn start(root: PathBuf, backend: Arc<dyn Backend>) -> std::io::Result<Self> {
        let (sender, receiver) = mpsc::channel::<Job>();
        let queued = Arc::new(Mutex::new(HashSet::new()));
        let worker = Worker { root, backend };
        let pending = queued.clone();
        std::thread::Builder::new()
            .name("acervo-pins".into())
            .spawn(move || {
                while let Ok(job) = receiver.recv() {
                    pending.lock().expect("lock").remove(&job);
                    worker.run(&job);
                }
            })?;
        Ok(Self { sender, queued })
    }

    fn push(&self, job: Job) {
        if self.queued.lock().expect("lock").insert(job.clone()) {
            let _ = self.sender.send(job);
        }
    }

    pub(crate) fn pin(&self, path: PathBuf) {
        self.push(Job::Pin(path));
    }

    pub(crate) fn free(&self, path: PathBuf) {
        self.push(Job::Free(path));
    }

    /// Confere tudo o que existe no disco: pins marcados com o app fechado (pelo Explorer ou pela
    /// CLI) ou que ficaram pela metade quando o app fechou.
    pub(crate) fn recheck(&self, root: &Path) {
        let mut pending = vec![root.to_path_buf()];
        while let Some(dir) = pending.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                self.changed(&path);
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    pending.push(path);
                }
            }
        }
    }

    /// Um caminho mudou (atributos, nome): confere se o pin pede alguma coisa. Roda na thread
    /// que observa a pasta, então só lê o estado e enfileira.
    pub(crate) fn changed(&self, path: &Path) {
        let Ok(meta) = std::fs::symlink_metadata(path) else {
            return;
        };
        let Ok(Some(state)) = state(path) else {
            return;
        };
        let parent_pinned = || {
            path.parent()
                .and_then(state_of)
                .is_some_and(|parent| parent.pin == Pin::Pinned)
        };
        match state.pin {
            Pin::Pinned if meta.is_dir() || state.on_disk < meta.len() => {
                self.pin(path.to_path_buf())
            }
            Pin::Unpinned => self.free(path.to_path_buf()),
            // Item novo dentro de pasta fixada: herda.
            Pin::Unspecified if parent_pinned() => self.pin(path.to_path_buf()),
            _ => {}
        }
    }
}

fn state_of(path: &Path) -> Option<PlaceholderState> {
    state(path).ok().flatten()
}

struct Worker {
    root: PathBuf,
    backend: Arc<dyn Backend>,
}

impl Worker {
    fn run(&self, job: &Job) {
        let result = match job {
            Job::Pin(path) => self.pin(path),
            Job::Free(path) => self.free(path),
        };
        if let Err(error) = result {
            tracing::warn!(?job, %error, "fixar/liberar falhou");
        }
    }

    /// Cria os placeholders do caminho até `path`, para itens de pastas que ninguém abriu ainda
    /// (fixar pela tela Explorar).
    fn ensure(&self, path: &Path) -> Result<(), MountError> {
        if path.exists() {
            return Ok(());
        }
        let Ok(relative) = path.strip_prefix(&self.root) else {
            return Ok(());
        };
        let mut current = self.root.clone();
        for part in relative.components() {
            let next = current.join(part);
            if !next.exists() {
                self.populate(&current)?;
            }
            current = next;
        }
        Ok(())
    }

    fn pin(&self, path: &Path) -> Result<(), MountError> {
        self.ensure(path)?;
        let Some(state) = state(path)? else {
            return Ok(());
        };
        if state.pin != Pin::Pinned {
            set_pin(path, PinState::Pinned)?;
        }
        if std::fs::symlink_metadata(path).map_err(io_error)?.is_dir() {
            // Subpastas que ninguém abriu ainda não têm placeholders: cria a partir do índice.
            self.populate(path)?;
            for child in std::fs::read_dir(path).map_err(io_error)?.flatten() {
                if let Err(error) = self.pin(&child.path()) {
                    tracing::warn!(caminho = %child.path().display(), %error, "não fixou");
                }
            }
            return Ok(());
        }
        let size = std::fs::symlink_metadata(path).map_err(io_error)?.len();
        if state.on_disk < size {
            tracing::info!(caminho = %path.display(), "baixando arquivo fixado");
            Placeholder::open(path)
                .map_err(win_error)?
                .hydrate(..)
                .map_err(win_error)?;
        }
        Ok(())
    }

    fn free(&self, path: &Path) -> Result<(), MountError> {
        let Some(state) = state(path)? else {
            return Ok(());
        };
        // Volta ao normal antes de tudo: se alguém abrir de novo, baixa e fica no cache como
        // qualquer outro. Numa pasta, tem que ser antes dos filhos, senão o observador vê um filho
        // normal dentro de pasta fixada e fixa de novo.
        if state.pin != Pin::Unspecified {
            set_pin(path, PinState::Unspecified)?;
        }
        if std::fs::symlink_metadata(path).map_err(io_error)?.is_dir() {
            for child in std::fs::read_dir(path).map_err(io_error)?.flatten() {
                if let Err(error) = self.free(&child.path()) {
                    tracing::warn!(caminho = %child.path().display(), %error, "não liberou");
                }
            }
        } else if state.on_disk > 0 {
            retry_busy(|| dehydrate(path))?;
        }
        Ok(())
    }

    fn populate(&self, dir: &Path) -> Result<(), MountError> {
        let relative = dir
            .strip_prefix(&self.root)
            .map(|rest| {
                rest.components()
                    .map(|part| part.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/")
            })
            .unwrap_or_default();
        let entries = self
            .backend
            .list(&relative)
            .map_err(|error| MountError::Windows(error.to_string()))?;
        let mut pending: Vec<PlaceholderCreateInfo> = entries
            .into_iter()
            .filter(|entry| !dir.join(&entry.name).exists())
            .map(placeholder)
            .collect();
        if let Err(error) = pending.create(dir) {
            tracing::warn!(pasta = %dir.display(), %error, "parte dos itens não foi criada");
        }
        Ok(())
    }
}
