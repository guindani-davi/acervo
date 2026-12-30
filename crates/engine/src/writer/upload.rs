//! O envio do conteúdo (numa chamada ou em blocos, continuando sessões guardadas), a escolha da
//! conta para arquivos novos e as pastas na nuvem.

use std::io::{Read, Seek, SeekFrom};
use std::time::{Duration, Instant};

use graph::{DriveItem, GraphError, SIMPLE_UPLOAD_MAX, UploadProgress};
use mount::LocalItem;

use super::failure::Failure;
use super::{Running, WriteService, folder_entry, join};
use crate::activity::NewTransfer;
use crate::dto::TransferDirection;
use crate::index::SavedUpload;
use crate::mount_backend::format_rfc3339;
use crate::plan::{self, NewFileGate};
use crate::write_rules::{Candidate, RESERVE_BYTES, choose_account};

/// Bloco de upload: múltiplo de 320 KiB, como o OneDrive exige (no máximo 60 MiB). Blocos
/// grandes gastam menos idas e voltas; cada envio em andamento guarda um bloco na memória.
const CHUNK: usize = 128 * 320 * 1024;

/// Espaço livre de cada conta é perguntado de novo depois disto.
const QUOTA_TTL: Duration = Duration::from_secs(60);

/// Para onde vai o conteúdo de um envio.
pub(super) enum Target<'a> {
    New {
        parent_id: &'a str,
        name: &'a str,
    },
    Replace {
        item_id: &'a str,
        if_match: Option<&'a str>,
    },
}

impl WriteService {
    /// Espaço livre de uma conta (guardado por um minuto).
    pub(super) fn remaining(&self, running: &Running, account_id: &str) -> Result<u64, Failure> {
        if let Some((remaining, at)) = self.state.lock().expect("lock").quotas.get(account_id)
            && at.elapsed() < QUOTA_TTL
        {
            return Ok(*remaining);
        }
        let remaining = self.block_on(running, async {
            let token = self.token(account_id).await?;
            let drive = self.accounts.graph().drive(&token).await?;
            Ok::<_, Failure>(drive.quota.map_or(u64::MAX, |quota| quota.remaining))
        })?;
        self.state
            .lock()
            .expect("lock")
            .quotas
            .insert(account_id.to_owned(), (remaining, Instant::now()));
        Ok(remaining)
    }

    pub(super) fn spend(&self, account_id: &str, bytes: u64) {
        if let Some((remaining, _)) = self.state.lock().expect("lock").quotas.get_mut(account_id) {
            *remaining = remaining.saturating_sub(bytes);
        }
    }

    /// Para qual conta vai um arquivo novo nesta pasta. Só contas prontas; se a pasta está mais
    /// completa numa conta que não está pronta, espera por ela ([`plan::new_file_gate`]).
    pub(super) fn place(&self, running: &Running, dir: &str, size: u64) -> Result<String, Failure> {
        let parts: Vec<&str> = dir.split('/').filter(|part| !part.is_empty()).collect();
        let gate = self.gate();
        let mut accounts = Vec::new();
        for record in self.config.get().accounts {
            if self
                .index
                .base_item_id(&record.id)
                .map_err(Failure::from)?
                .is_none()
            {
                continue;
            }
            let mut depth = 0;
            for len in (1..=parts.len()).rev() {
                let prefix = parts[..len].join("/");
                if self
                    .index
                    .folder_id(&record.id, &prefix)
                    .map_err(Failure::from)?
                    .is_some()
                {
                    depth = len;
                    break;
                }
            }
            let ready = gate.ready(&record.id);
            accounts.push((record.id, ready, depth));
        }
        let depths: Vec<(bool, usize)> = accounts
            .iter()
            .map(|(_, ready, depth)| (*ready, *depth))
            .collect();
        let chosen = match plan::new_file_gate(&depths) {
            NewFileGate::Wait => {
                let waiting = accounts
                    .iter()
                    .find(|(_, ready, _)| !ready)
                    .map_or("", |(id, _, _)| id.as_str());
                return Err(Failure::waiting(waiting));
            }
            NewFileGate::Choose(chosen) => chosen,
        };
        let mut candidates = Vec::new();
        let mut last_error = None;
        for index in chosen {
            let (account_id, _, depth) = &accounts[index];
            match self.remaining(running, account_id) {
                Ok(remaining) => candidates.push(Candidate {
                    account_id: account_id.clone(),
                    depth: *depth,
                    remaining,
                }),
                Err(error) => last_error = Some(error),
            }
        }
        if candidates.is_empty()
            && let Some(error) = last_error
        {
            return Err(error);
        }
        choose_account(&candidates, size, RESERVE_BYTES)
            .map(|candidate| candidate.account_id.clone())
            .map_err(|error| Failure::Permanent(error.to_string()))
    }

    /// Garante a pasta `dir` na conta, criando o que faltar, e devolve o ID dela. As pastas
    /// criadas no computador viram placeholders.
    pub(super) fn ensure_folders(
        &self,
        running: &Running,
        account_id: &str,
        dir: &str,
    ) -> Result<String, Failure> {
        let mut current = self
            .index
            .base_item_id(account_id)
            .map_err(Failure::from)?
            .ok_or_else(|| Failure::Retry("a conta ainda não sincronizou".into()))?;
        let mut path = String::new();
        let mut cloud_path = String::new();
        for part in dir.split('/').filter(|part| !part.is_empty()) {
            path = join(&path, part);
            match self
                .index
                .folder_id(account_id, &path)
                .map_err(Failure::from)?
            {
                Some(id) => {
                    current = id;
                    cloud_path = join(&cloud_path, part);
                }
                None => {
                    let item = self.block_on(running, async {
                        let token = self.token(account_id).await?;
                        Ok::<_, Failure>(
                            self.accounts
                                .graph()
                                .create_folder(&token, &current, part)
                                .await?,
                        )
                    })?;
                    cloud_path = join(&cloud_path, &item.name);
                    self.index
                        .place(account_id, &item, &cloud_path)
                        .map_err(Failure::from)?;
                    tracing::info!(pasta = %path, conta = account_id, "pasta criada na nuvem");
                    current = item.id;
                }
            }
            // Pasta criada no computador: passa a ser do Acervo.
            if let Ok(Some(local)) = running.handle.inspect(&path)
                && local.placeholder.is_none()
                && let Err(error) = running.handle.convert(&path, &folder_entry(part))
            {
                tracing::debug!(pasta = %path, %error, "pasta continua comum");
            }
        }
        Ok(current)
    }

    /// O caminho da pasta na conta, com os nomes como estão na nuvem.
    pub(super) fn cloud_dir(&self, account_id: &str, dir: &str) -> String {
        if dir.is_empty() {
            return String::new();
        }
        self.index
            .items_at(dir)
            .ok()
            .and_then(|items| {
                items
                    .into_iter()
                    .find(|item| item.account_id == account_id && item.is_folder)
            })
            .map_or_else(|| dir.to_owned(), |item| item.path)
    }

    /// Envia o conteúdo do arquivo: numa chamada só até 4 MB, senão em blocos, continuando uma
    /// sessão guardada se o arquivo for o mesmo.
    pub(super) fn send(
        &self,
        running: &Running,
        path: &str,
        local: &LocalItem,
        account_id: &str,
        target: Target<'_>,
    ) -> Result<DriveItem, Failure> {
        let mut file = running.handle.open_stable(path)?;
        let size = file.metadata()?.len();
        // A nuvem guarda a data do arquivo no computador, e não a do envio (M7).
        let modified = local.modified_unix.map(format_rfc3339);
        let transfer = self.activity.start(NewTransfer {
            direction: TransferDirection::Upload,
            path,
            account_id,
            process: None,
            range: 0..size,
            file_size: size,
        });
        let result = if size <= SIMPLE_UPLOAD_MAX {
            let mut content = Vec::with_capacity(size as usize);
            file.read_to_end(&mut content)
                .map_err(Failure::from)
                .and_then(|_| {
                    self.block_on(running, async {
                        let token = self.token(account_id).await?;
                        let graph = self.accounts.graph();
                        let item = match target {
                            Target::New { parent_id, name } => {
                                graph.upload_new(&token, parent_id, name, content).await?
                            }
                            Target::Replace { item_id, if_match } => {
                                graph
                                    .upload_replace(&token, item_id, content, if_match)
                                    .await?
                            }
                        };
                        let Some(modified) = modified.as_deref() else {
                            return Ok(item);
                        };
                        match graph.set_modified(&token, &item.id, modified).await {
                            Ok(updated) => Ok::<_, Failure>(updated),
                            Err(error) => {
                                // O conteúdo já subiu; sem a data, a nuvem mostra a do envio.
                                tracing::warn!(caminho = path, %error, "não foi possível gravar a data na nuvem");
                                Ok(item)
                            }
                        }
                    })
                })
                .inspect(|_| self.activity.progress(transfer, size))
        } else {
            self.send_chunks(
                running,
                path,
                local,
                account_id,
                &target,
                &mut file,
                size,
                transfer,
                modified.as_deref(),
            )
        };
        self.activity
            .finish(transfer, result.as_ref().err().map(Failure::message));
        result
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn send_chunks(
        &self,
        running: &Running,
        path: &str,
        local: &LocalItem,
        account_id: &str,
        target: &Target<'_>,
        file: &mut std::fs::File,
        size: u64,
        transfer: crate::activity::TransferId,
        modified: Option<&str>,
    ) -> Result<DriveItem, Failure> {
        let graph = self.accounts.graph();
        // Uma sessão guardada só serve para o mesmo arquivo, do mesmo tamanho e data.
        let saved = self
            .index
            .saved_upload(path)
            .map_err(Failure::from)?
            .filter(|saved| {
                saved.size == size
                    && saved.modified == local.modified_unix
                    && saved.account_id == account_id
                    && match target {
                        Target::New { parent_id, name } => {
                            saved.parent_id.as_deref() == Some(*parent_id)
                                && saved.name.as_deref() == Some(*name)
                        }
                        Target::Replace { item_id, .. } => {
                            saved.item_id.as_deref() == Some(*item_id)
                        }
                    }
            });
        for attempt in 0..2 {
            let resumed = match (&saved, attempt) {
                (Some(saved), 0) => self
                    .block_on(running, graph.upload_status(&saved.upload_url))
                    .ok()
                    .map(|session| (saved.upload_url.clone(), session.next_offset().unwrap_or(0))),
                _ => None,
            };
            let (upload_url, mut offset) = match resumed {
                Some(resumed) => {
                    tracing::info!(caminho = path, de = resumed.1, "continuando envio");
                    resumed
                }
                None => {
                    let session = self.block_on(running, async {
                        let token = self.token(account_id).await?;
                        let session = match target {
                            Target::New { parent_id, name } => {
                                graph
                                    .upload_session_new(&token, parent_id, name, modified)
                                    .await?
                            }
                            Target::Replace { item_id, if_match } => {
                                graph
                                    .upload_session_replace(&token, item_id, *if_match, modified)
                                    .await?
                            }
                        };
                        Ok::<_, Failure>(session)
                    })?;
                    let (item_id, parent_id, name) = match target {
                        Target::New { parent_id, name } => (
                            None,
                            Some((*parent_id).to_owned()),
                            Some((*name).to_owned()),
                        ),
                        Target::Replace { item_id, .. } => {
                            (Some((*item_id).to_owned()), None, None)
                        }
                    };
                    self.index
                        .save_upload(
                            path,
                            &SavedUpload {
                                upload_url: session.upload_url.clone(),
                                size,
                                modified: local.modified_unix,
                                account_id: account_id.to_owned(),
                                item_id,
                                parent_id,
                                name,
                            },
                        )
                        .map_err(Failure::from)?;
                    (session.upload_url, 0)
                }
            };
            let mut buffer = vec![0u8; CHUNK];
            loop {
                file.seek(SeekFrom::Start(offset))?;
                let want = CHUNK.min((size - offset) as usize);
                file.read_exact(&mut buffer[..want])?;
                let result = self.block_on(
                    running,
                    graph.upload_chunk(&upload_url, offset, size, buffer[..want].to_vec()),
                );
                match result {
                    Ok(UploadProgress::Next(next)) => {
                        offset = next;
                        self.activity.progress(transfer, offset);
                    }
                    Ok(UploadProgress::Done(item)) => {
                        let _ = self.index.forget_upload(path);
                        self.activity.progress(transfer, size);
                        return Ok(*item);
                    }
                    Err(GraphError::UploadExpired) if attempt == 0 => {
                        let _ = self.index.forget_upload(path);
                        break;
                    }
                    Err(error) => {
                        if matches!(error, GraphError::Conflict(_)) {
                            let _ = self.index.forget_upload(path);
                            self.block_on(running, graph.cancel_upload(&upload_url));
                        }
                        return Err(error.into());
                    }
                }
            }
        }
        Err(Failure::Retry(
            "a sessão de upload venceu duas vezes".into(),
        ))
    }
}
