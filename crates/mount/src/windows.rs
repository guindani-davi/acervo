//! A ligação com a Cloud Files API, pelo crate `cloud-filter`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc;
use std::thread::JoinHandle;

use cloud_filter::error::{CResult, CloudErrorKind};
use cloud_filter::filter::{Request, StateWatchEvent, SyncFilter, info, ticket};
use cloud_filter::metadata::Metadata;
use cloud_filter::placeholder::{Placeholder, UpdateOptions};
use cloud_filter::placeholder_create_info::PlaceholderCreateInfo;
use cloud_filter::root::{
    HydrationPolicy, HydrationType, PopulationType, SecurityId, Session, SyncRootId,
    SyncRootIdBuilder, SyncRootInfo,
};
use cloud_filter::utility::WriteAt;
use nt_time::FileTime;

use crate::local::Pins;
use crate::{
    AlignedWriter, BLOCK, Backend, BackendError, Entry, Inflight, MountError, MountOptions,
    ReadAhead, ReadRequest, RenameTarget, Served,
};

/// Nome do provedor no registro do Windows.
const PROVIDER_NAME: &str = "Acervo";

/// De quanto em quanto os dados baixados são entregues ao Windows.
const WRITE_CHUNK: usize = 1 << 20;

/// Placeholders entregues ao Windows de cada vez.
const PLACEHOLDER_BATCH: usize = 500;

/// Intervalo mínimo entre duas linhas de log da mesma leitura com falha.
const FAILURE_LOG_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

fn root_id() -> Result<SyncRootId, MountError> {
    let sid = SecurityId::current_user().map_err(windows_error)?;
    Ok(SyncRootIdBuilder::new(PROVIDER_NAME)
        .user_security_id(sid)
        .account_name("acervo")
        .build())
}

pub(crate) fn windows_error(error: impl std::fmt::Display) -> MountError {
    MountError::Windows(error.to_string())
}

fn same_path(a: &Path, b: &Path) -> bool {
    let normalize = |path: &Path| {
        path.to_string_lossy()
            .trim_end_matches('\\')
            .trim_start_matches(r"\\?\")
            .to_lowercase()
    };
    normalize(a) == normalize(b)
}

/// Política de hidratação. A `Partial` não é suportada pelo Windows (a documentação de
/// `CF_HYDRATION_POLICY_PRIMARY` avisa) e na prática age como a `Full`: ler 1 byte baixa o
/// arquivo inteiro. Na `Progressive` a leitura termina assim que o trecho pedido chega, e o resto
/// só é baixado enquanto o arquivo continua aberto.
const HYDRATION: HydrationType = HydrationType::Progressive;

fn sync_root_info(options: &MountOptions) -> Result<SyncRootInfo, MountError> {
    SyncRootInfo::default()
        .with_display_name(&options.display_name)
        .with_hydration_type(HYDRATION)
        .with_hydration_policy(HydrationPolicy::AutoDehydrationAllowed)
        .with_population_type(PopulationType::Full)
        .with_allow_pinning(true)
        .with_icon(&options.icon)
        .with_version(&options.version)
        .with_path(&options.path)
        .map_err(windows_error)
}

fn register(options: &MountOptions, id: &SyncRootId) -> Result<(), MountError> {
    if id.is_registered().map_err(windows_error)? {
        let registered = id.info().map_err(windows_error)?;
        if same_path(&registered.path(), &options.path) {
            if registered.hydration_type() != HYDRATION {
                // Registro de uma versão anterior: atualiza no lugar, sem desfazer a pasta.
                tracing::info!(antes = ?registered.hydration_type(), depois = ?HYDRATION, "política de hidratação atualizada");
                id.register(sync_root_info(options)?)
                    .map_err(windows_error)?;
            }
            return Ok(());
        }
        let registered = registered.path();
        // A pasta mudou de lugar na configuração: desfaz o registro antigo.
        tracing::info!(antes = %registered.display(), depois = %options.path.display(), "pasta do Acervo mudou de lugar");
        id.unregister().map_err(windows_error)?;
    }

    if options.path.exists() {
        let empty = std::fs::read_dir(&options.path)
            .map_err(windows_error)?
            .next()
            .is_none();
        if !empty && !options.was_ours {
            return Err(MountError::PathInUse(options.path.clone()));
        }
        if !empty {
            tracing::info!(pasta = %options.path.display(), "registrando de novo a pasta que já era do Acervo");
        }
    } else {
        std::fs::create_dir_all(&options.path).map_err(windows_error)?;
    }

    id.register(sync_root_info(options)?).map_err(windows_error)
}

pub(crate) fn unregister(path: &Path) -> Result<(), MountError> {
    let id = root_id()?;
    if id.is_registered().map_err(windows_error)? {
        let registered = id.info().map_err(windows_error)?.path();
        if !same_path(&registered, path) {
            return Err(MountError::Windows(format!(
                "a pasta registrada é {}",
                registered.display()
            )));
        }
        id.unregister().map_err(windows_error)?;
    }
    Ok(())
}

/// Faz o Windows pedir de novo o conteúdo da raiz e de cada pasta já aberta.
///
/// O Windows pede o conteúdo de uma pasta uma vez e depois considera a pasta completa. Depois de
/// uma sincronização (ou se a primeira resposta veio vazia, antes de as contas sincronizarem),
/// isso reativa o pedido: na próxima vez que alguém abrir a pasta, os itens que faltam são
/// criados. Listar as pastas daqui não dispara pedidos, porque o Windows ignora as listagens
/// feitas pelo próprio provedor.
/// `ERROR_NOT_A_CLOUD_FILE`, como aparece na mensagem do erro.
const NOT_A_CLOUD_FILE: &str = "0x80070178";

pub(crate) fn refresh(root: &Path) -> usize {
    let mut pending = vec![root.to_path_buf()];
    let mut refreshed = 0;
    while let Some(dir) = pending.pop() {
        match enable_population(&dir) {
            Ok(()) => refreshed += 1,
            // Pasta comum (criada no computador, ou ainda não religada depois de um registro
            // desfeito): nada dentro dela é do Windows pedir.
            Err(error) if error.to_string().contains(NOT_A_CLOUD_FILE) => {
                tracing::debug!(pasta = %dir.display(), "pasta comum, sem reativar");
                continue;
            }
            Err(error) => tracing::warn!(pasta = %dir.display(), %error, "não reativou a pasta"),
        }
        let Ok(children) = std::fs::read_dir(&dir) else {
            continue;
        };
        for child in children.flatten() {
            if child.file_type().is_ok_and(|kind| kind.is_dir()) {
                pending.push(child.path());
            }
        }
    }
    refreshed
}

pub(crate) fn enable_population(dir: &Path) -> std::io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    // Sem acesso a dados (não dispara download) e com BACKUP_SEMANTICS (abre pastas).
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let file = std::fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(dir)?;
    Placeholder::from(file)
        .update(UpdateOptions::default().has_children(), None)
        .map(drop)
        .map_err(std::io::Error::other)
}

/// A conexão vive numa thread própria e termina quando o [`Connected`] é descartado.
pub(crate) struct Connected {
    pub(crate) root: PathBuf,
    pub(crate) pins: Arc<Pins>,
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Connected {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub(crate) fn connect(
    options: &MountOptions,
    backend: Arc<dyn Backend>,
) -> Result<Connected, MountError> {
    let id = root_id()?;
    register(options, &id)?;

    let root = options.path.clone();
    let pins = Arc::new(Pins::start(root.clone(), backend.clone()).map_err(windows_error)?);
    let filter_pins = pins.clone();
    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    let (ready_tx, ready_rx) = mpsc::channel::<Result<(), MountError>>();
    let thread = std::thread::Builder::new()
        .name("acervo-mount".into())
        .spawn(move || {
            let filter = AcervoFilter {
                root: root.clone(),
                backend,
                pins: filter_pins,
                failures: Default::default(),
                readahead: Default::default(),
                inflight: Default::default(),
            };
            match Session::new().connect(&root, filter) {
                Ok(connection) => {
                    let _ = ready_tx.send(Ok(()));
                    // Bloqueia até o `Connected` ser descartado.
                    let _ = stop_rx.recv();
                    drop(connection);
                }
                Err(error) => {
                    let _ = ready_tx.send(Err(windows_error(error)));
                }
            }
        })
        .map_err(windows_error)?;

    let connected = ready_rx
        .recv()
        .map_err(|_| MountError::Windows("a conexão terminou antes de começar".into()))?;
    connected?;
    // Corrige pastas que ficaram marcadas como completas numa execução anterior.
    let refreshed = refresh(&options.path);
    tracing::info!(pastas = refreshed, "pasta do Acervo conectada");
    // Pins marcados enquanto o app estava fechado: percorre o disco numa thread à parte.
    let recheck_pins = pins.clone();
    let recheck_root = options.path.clone();
    let _ = std::thread::Builder::new()
        .name("acervo-pins-recheck".into())
        .spawn(move || recheck_pins.recheck(&recheck_root));
    Ok(Connected {
        root: options.path.clone(),
        pins,
        stop: Some(stop_tx),
        thread: Some(thread),
    })
}

struct AcervoFilter {
    root: PathBuf,
    backend: Arc<dyn Backend>,
    pins: Arc<Pins>,
    /// Última vez que a falha de cada arquivo foi para o log.
    failures: std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>,
    /// Leitura antecipada por arquivo: cresce em leitura sequencial.
    readahead: std::sync::Mutex<ReadAhead>,
    /// Downloads em andamento, para um pedido não baixar de novo o que outro está baixando.
    inflight: Inflight,
}

impl AcervoFilter {
    /// `C:\Users\x\Acervo\jogos\snes` → `jogos/snes`.
    fn should_log(&self, path: &str) -> bool {
        let mut logged = self.failures.lock().expect("lock");
        let now = std::time::Instant::now();
        logged.retain(|_, at| now.duration_since(*at) < FAILURE_LOG_INTERVAL);
        if logged.contains_key(path) {
            return false;
        }
        logged.insert(path.to_owned(), now);
        true
    }

    /// Baixa `wanted` (com leitura antecipada) e entrega ao Windows, deixando os bytes à vista
    /// de outros pedidos do mesmo arquivo enquanto chegam.
    fn download(
        &self,
        request: &Request,
        ticket: &ticket::FetchData,
        file: i64,
        wanted: std::ops::Range<u64>,
    ) -> CResult<()> {
        let file_size = request.file_size();
        let range = self.readahead.lock().expect("lock").plan(
            file,
            wanted.clone(),
            file_size,
            std::time::Instant::now(),
        );
        let read = ReadRequest {
            blob: request.file_blob().to_vec(),
            path: self.relative(&request.path()),
            file_size,
            range: range.clone(),
            required: wanted,
            process: request.process().map(|process| {
                process
                    .path()
                    .and_then(|path| {
                        path.file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                    })
                    .unwrap_or_else(|| process.name().to_string_lossy().into_owned())
            }),
        };

        let total = range.end - range.start;
        // Só trechos de leitura antecipada ficam à vista de outros pedidos (os bytes ficam na
        // memória até o fim). Um download do arquivo inteiro (fixar) vai direto para o disco.
        let transfer = (total <= crate::readahead::MAX)
            .then(|| self.inflight.begin(file, range.start, range.end, file_size));
        let mut writer = AlignedWriter::new(range.start, WRITE_CHUNK, |data: &[u8], offset| {
            ticket.write_at(data, offset).map_err(|error| {
                tracing::debug!(%error, offset, "o Windows recusou os dados (leitura cancelada?)");
                BackendError::Cancelled
            })?;
            if let Some(transfer) = &transfer {
                transfer.push(data);
            }
            let _ = ticket.report_progress(total, offset + data.len() as u64 - range.start);
            Ok(())
        });
        let result = self
            .backend
            .read(&read, &mut |data| writer.write(data))
            .and_then(|()| writer.finish().map(drop));
        if let Some(transfer) = transfer {
            transfer.finish(result.is_ok());
            self.inflight.end(file, &transfer);
        }
        result.map_err(|error| {
            // Cancelada = o programa fechou o arquivo; não é falha. O Windows repete leituras com
            // falha várias vezes por segundo: uma linha por arquivo e minuto.
            if !matches!(error, BackendError::Cancelled) && self.should_log(&read.path) {
                tracing::warn!(arquivo = %read.path, %error, "leitura falhou");
            }
            cloud_error(error)
        })
    }

    fn relative(&self, path: &Path) -> String {
        let root_parts = self.root.components().count();
        let parts: Vec<String> = path
            .components()
            .skip(root_parts)
            .map(|part| part.as_os_str().to_string_lossy().into_owned())
            .collect();
        parts.join("/")
    }
}

/// O pedido veio do próprio Acervo (apagar o que sumiu da nuvem, por exemplo).
fn is_own(request: &Request) -> bool {
    request
        .process()
        .is_some_and(|process| process.id() == std::process::id())
}

/// `C:\$Recycle.Bin\S-1-5-...\$R0A1B2C.zip`.
fn is_recycle_bin(path: &Path) -> bool {
    path.components().any(|part| {
        part.as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case("$Recycle.Bin")
    })
}

fn cloud_error(error: BackendError) -> CloudErrorKind {
    match error {
        BackendError::NotFound | BackendError::Changed => CloudErrorKind::NotInSync,
        BackendError::Network(_) => CloudErrorKind::NetworkUnavailable,
        BackendError::NeedsLogin => CloudErrorKind::AuthenticationFailed,
        BackendError::Cancelled => CloudErrorKind::RequestCancelled,
        BackendError::Refused(_) => CloudErrorKind::NotSupported,
        BackendError::Other(_) => CloudErrorKind::Unsuccessful,
    }
}

pub(crate) fn metadata(entry: &Entry) -> Metadata {
    let written = entry
        .modified_unix
        .and_then(|seconds| FileTime::from_unix_time_secs(seconds).ok())
        .unwrap_or(FileTime::NT_TIME_EPOCH);
    if entry.is_folder {
        Metadata::directory()
    } else {
        Metadata::file().size(entry.size)
    }
    .created(written)
    .written(written)
    .changed(written)
}

pub(crate) fn placeholder(entry: Entry) -> PlaceholderCreateInfo {
    PlaceholderCreateInfo::new(&entry.name)
        .metadata(metadata(&entry))
        .mark_in_sync()
        .blob(entry.blob)
}

impl SyncFilter for AcervoFilter {
    fn fetch_placeholders(
        &self,
        request: Request,
        ticket: ticket::FetchPlaceholders,
        _info: info::FetchPlaceholders,
    ) -> CResult<()> {
        let dir = request.path();
        let relative = self.relative(&dir);
        let entries = self.backend.list(&relative).map_err(|error| {
            // Falhar deixa a pasta sem conteúdo marcado; o Windows pede de novo na próxima vez.
            tracing::warn!(pasta = %relative, %error, "não foi possível listar");
            cloud_error(error)
        })?;
        let mut pending: Vec<PlaceholderCreateInfo> = entries
            .into_iter()
            // O que já existe no disco (criado antes, ou arquivo local) fica como está.
            .filter(|entry| !dir.join(&entry.name).exists())
            .map(placeholder)
            .collect();
        tracing::info!(pasta = %relative, itens = pending.len(), "Windows pediu o conteúdo da pasta");
        let mut created = 0;
        let mut first_error = None;
        for batch in pending.chunks_mut(PLACEHOLDER_BATCH) {
            // Um item recusado não derruba a pasta: os outros são criados e o erro vai para o log.
            if let Err(error) = ticket.pass_with_placeholders(batch) {
                tracing::warn!(pasta = %relative, %error, "o Windows recusou parte dos itens");
            }
            for entry in batch.iter() {
                match entry.result() {
                    Ok(_) => created += 1,
                    Err(error) => {
                        tracing::warn!(pasta = %relative, %error, "item recusado pelo Windows");
                        first_error.get_or_insert(error);
                    }
                }
            }
        }
        if created == 0 && !pending.is_empty() {
            // Nada entrou: responder sucesso marcaria a pasta como vazia.
            tracing::error!(pasta = %relative, erro = ?first_error, "nenhum item da pasta foi aceito");
            return Err(CloudErrorKind::Unsuccessful);
        }
        Ok(())
    }

    fn fetch_data(
        &self,
        request: Request,
        ticket: ticket::FetchData,
        info: info::FetchData,
    ) -> CResult<()> {
        if is_own(&request) && crate::local_only::blocked(&self.relative(&request.path())) {
            // O próprio app conferindo o hash: o que não está no disco não é baixado.
            return Err(CloudErrorKind::Unsuccessful);
        }
        let required = info.required_file_range();
        let file_size = request.file_size();
        let file = request.file_id();
        // O que precisa ser entregue, em blocos inteiros (exigência do Windows).
        let need_end = required
            .end
            .div_ceil(BLOCK)
            .saturating_mul(BLOCK)
            .min(file_size);
        let mut position = required.start / BLOCK * BLOCK;
        while position < need_end {
            // Outro pedido já está baixando este trecho: espera os bytes e entrega da memória.
            if let Some(transfer) = self.inflight.covering(file, position) {
                let until = need_end.min(transfer.end);
                let served = transfer.serve(position, until, &mut |data, offset| {
                    ticket.write_at(data, offset).map_err(|error| {
                        tracing::debug!(%error, offset, "o Windows recusou os dados (leitura cancelada?)");
                    })
                });
                match served {
                    Ok(()) => position = until,
                    Err(Served::Cancelled) => return Err(CloudErrorKind::RequestCancelled),
                    // O download parou no meio: o resto é baixado aqui.
                    Err(Served::Stopped { from }) => position = from,
                }
                continue;
            }
            self.download(&request, &ticket, file, position..need_end)?;
            position = need_end;
        }
        Ok(())
    }

    fn dehydrate(
        &self,
        _request: Request,
        ticket: ticket::Dehydrate,
        _info: info::Dehydrate,
    ) -> CResult<()> {
        // "Liberar espaço" no Explorer: o arquivo volta a ficar só na nuvem.
        ticket.pass().map_err(|_| CloudErrorKind::Unsuccessful)
    }

    fn delete(&self, request: Request, ticket: ticket::Delete, info: info::Delete) -> CResult<()> {
        // O próprio Acervo apaga o que sumiu da nuvem; desfazer uma exclusão sempre passa.
        if is_own(&request) || info.is_undelete() {
            return ticket.pass().map_err(|_| CloudErrorKind::Unsuccessful);
        }
        let path = self.relative(&request.path());
        match self
            .backend
            .delete_requested(&path, info.is_directory(), request.file_blob())
        {
            Ok(()) => ticket.pass().map_err(|_| CloudErrorKind::Unsuccessful),
            Err(error) => {
                tracing::info!(caminho = %path, %error, "exclusão recusada");
                Err(cloud_error(error))
            }
        }
    }

    fn rename(&self, request: Request, ticket: ticket::Rename, info: info::Rename) -> CResult<()> {
        if is_own(&request) {
            return ticket.pass().map_err(|_| CloudErrorKind::Unsuccessful);
        }
        let from = self.relative(&request.path());
        let target_path = info.target_path();
        let target = if !info.source_in_scope() {
            // Voltando para o Acervo de fora (da Lixeira, por exemplo): o item da nuvem já foi
            // apagado ou está para ser. Recusado; restaurar é pela lixeira do OneDrive.
            tracing::info!(destino = %target_path.display(), "item de fora recusado");
            return Err(CloudErrorKind::NotSupported);
        } else if info.target_in_scope() {
            RenameTarget::Inside(self.relative(&target_path))
        } else if is_recycle_bin(&target_path) {
            RenameTarget::RecycleBin
        } else {
            RenameTarget::Outside
        };
        match self.backend.rename_requested(
            &from,
            &target,
            info.is_directory(),
            request.file_blob(),
        ) {
            Ok(()) => ticket.pass().map_err(|_| CloudErrorKind::Unsuccessful),
            Err(error) => {
                tracing::info!(caminho = %from, ?target, %error, "renomear recusado");
                Err(cloud_error(error))
            }
        }
    }

    fn state_changed(&self, event: StateWatchEvent) {
        match event {
            StateWatchEvent::Changed(paths) => {
                for path in paths {
                    self.pins.changed(&path);
                    if path.starts_with(&self.root) && path != self.root {
                        self.backend.local_changed(&self.relative(&path));
                    }
                }
            }
            StateWatchEvent::Stopped(error) => {
                tracing::warn!(%error, "parou de observar a pasta (fixar/liberar pelo Explorer)");
            }
        }
    }
}
