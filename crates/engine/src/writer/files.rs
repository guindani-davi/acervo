//! Arquivos novos e alterados: executa as decisões de [`crate::plan`] para um caminho da fila.

use std::time::{Duration, Instant};

use graph::{DriveItem, GraphError};
use mount::{Entry, LocalItem};

use super::failure::{Failure, Outcome};
use super::upload::Target;
use super::{Running, SETTLE, WriteService, entry_for, folder_entry, join, now_unix, synced_row};
use crate::hash;
use crate::index::{SyncedFile, key};
use crate::mount_backend::{decode_blob_full, encode_blob, parse_rfc3339};
use crate::plan::{self, Changed, FileStep, Plain};
use crate::write_rules::{conflict_name, split_path};

impl WriteService {
    pub(super) fn sync_path(&self, running: &Running, path: &str) -> Outcome {
        let ignored = self.ignore_list().is_ignored(path);
        let local = if ignored {
            None
        } else {
            running.handle.inspect(path)?
        };
        match plan::file_step(local.as_ref(), ignored) {
            FileStep::Nothing => Ok(()),
            FileStep::QueueChildren => {
                if let Ok(children) = running.handle.scan(path) {
                    let mut state = self.state.lock().expect("lock");
                    let now = Instant::now();
                    for child in children {
                        let child_path = join(path, &child.name);
                        state
                            .dirty
                            .entry(key(&child_path))
                            .or_insert((child_path, now));
                    }
                }
                Ok(())
            }
            FileStep::Plain => {
                let local = local.expect("arquivo");
                if self.reclaim_file(running, path, &local)? {
                    Ok(())
                } else {
                    self.upload_new(running, path, &local)
                }
            }
            FileStep::Changed => self.upload_changed(running, path, &local.expect("arquivo")),
        }
    }

    /// Depois de um registro desfeito (desinstalar, `acervo-cli unmount`), as pastas e os
    /// arquivos baixados viram comuns. Pastas que o índice conhece voltam a ser placeholders,
    /// de cima para baixo, junto com os arquivos baixados de cada uma. Só no fim o Windows volta
    /// a pedir o conteúdo delas: antes, os itens da nuvem esbarrariam nos arquivos comuns.
    pub(super) fn reclaim_folders(&self, running: &Running) {
        let mut pending = vec![String::new()];
        let mut reclaimed = Vec::new();
        let mut files = 0;
        while let Some(dir) = pending.pop() {
            let Ok(children) = running.handle.scan(&dir) else {
                continue;
            };
            let dir_reclaimed = reclaimed.contains(&dir);
            for child in children {
                let path = join(&dir, &child.name);
                if !child.is_folder {
                    // Arquivos das pastas religadas agora (os outros passam pela fila).
                    if dir_reclaimed
                        && child.placeholder.is_none()
                        && !self.ignore_list().is_ignored(&path)
                        && matches!(self.reclaim_file(running, &path, &child), Ok(true))
                    {
                        files += 1;
                    }
                    continue;
                }
                if child.placeholder.is_some() {
                    pending.push(path);
                    continue;
                }
                let known = self
                    .index
                    .items_at(&path)
                    .is_ok_and(|items| items.iter().any(|item| item.is_folder));
                if !known {
                    continue;
                }
                match running.handle.convert(&path, &folder_entry(&child.name)) {
                    Ok(()) => {
                        reclaimed.push(path.clone());
                        pending.push(path);
                    }
                    Err(error) => {
                        tracing::warn!(caminho = %path, %error, "pasta não voltou a ser do Acervo")
                    }
                }
            }
        }
        if reclaimed.is_empty() {
            return;
        }
        for path in &reclaimed {
            running.handle.refresh_dir(path);
        }
        running.handle.refresh_dir("");
        tracing::info!(
            pastas = reclaimed.len(),
            arquivos = files,
            "pastas religadas ao Acervo"
        );
    }

    /// Arquivo comum no caminho de um item da nuvem ([`plan::plain_file`]): igual a ele, volta a
    /// ser placeholder sincronizado sem enviar nada; o mesmo item alterado só no computador volta
    /// a ser placeholder e sobe como alteração. Devolve se o arquivo foi resolvido assim.
    pub(super) fn reclaim_file(
        &self,
        running: &Running,
        path: &str,
        local: &LocalItem,
    ) -> Result<bool, Failure> {
        let items = self.index.items_at(path).map_err(Failure::from)?;
        let row = self.index.synced(path).map_err(Failure::from)?;
        let decision = plan::plain_file(local, &items, row.as_ref(), || {
            let file = running.handle.open_stable(path)?;
            Ok::<_, Failure>(Some(hash::quick_xor(file)?))
        })?;
        let item = match decision {
            Plain::UploadNew => return Ok(false),
            Plain::AdoptAsChange(item) => {
                let modified = item.modified_at.as_deref().and_then(parse_rfc3339);
                running
                    .handle
                    .adopt(path, &encode_blob(&item.account_id, &item.id, modified))?;
                tracing::info!(
                    caminho = path,
                    "arquivo trocado por inteiro no computador; sobe como alteração"
                );
                self.retry_path(path, Duration::ZERO);
                return Ok(true);
            }
            Plain::Reclaim(item) => item,
        };
        let modified = item.modified_at.as_deref().and_then(parse_rfc3339);
        let entry = Entry {
            name: item.name.clone(),
            is_folder: false,
            size: item.size,
            modified_unix: modified,
            blob: encode_blob(&item.account_id, &item.id, modified),
        };
        running
            .handle
            .convert(path, &entry)
            .map_err(Failure::from)?;
        self.remember(
            running,
            SyncedFile {
                path: path.to_owned(),
                account_id: item.account_id.clone(),
                item_id: item.id.clone(),
                size: item.size,
                local_mtime: None,
                cloud_mtime: modified,
                ctag: None,
                quick_xor: item.quick_xor.clone(),
            },
        )?;
        tracing::info!(
            caminho = path,
            "arquivo do computador religado ao item da nuvem"
        );
        Ok(true)
    }

    /// A linha do registro para o placeholder em `path`, se ainda vale ([`plan::valid_row`]).
    pub(super) fn synced_for(
        &self,
        path: &str,
        local: &LocalItem,
    ) -> Result<Option<SyncedFile>, Failure> {
        let row = self.index.synced(path).map_err(Failure::from)?;
        Ok(plan::valid_row(local, row))
    }

    /// Lê o hash de um placeholder sem baixar nada: `None` se o conteúdo não está inteiro no
    /// disco (o pedido de dados do próprio app falha em vez de baixar).
    pub(super) fn local_hash(
        &self,
        running: &Running,
        path: &str,
    ) -> Result<Option<String>, Failure> {
        let file = running.handle.open_local_only(path)?;
        match hash::quick_xor(file) {
            Ok(actual) => Ok(Some(actual)),
            Err(error) => {
                // Um trecho não estava no disco (o Windows disse que estava).
                tracing::debug!(caminho = path, %error, "arquivo não está inteiro no disco");
                Ok(None)
            }
        }
    }

    /// Grava no registro que `row.path` está igual nos dois lados, com a data e o tamanho que o
    /// arquivo tem agora no disco (converter e marcar como sincronizado mudam a data).
    pub(super) fn remember(&self, running: &Running, mut row: SyncedFile) -> Result<(), Failure> {
        if let Some(now) = running.handle.inspect(&row.path)? {
            row.size = now.size;
            row.local_mtime = now.modified_unix;
        }
        self.index
            .record_synced(&row, now_unix())
            .map_err(Failure::from)
    }

    pub(super) fn upload_new(&self, running: &Running, path: &str, local: &LocalItem) -> Outcome {
        let (dir, name) = split_path(path);
        let account_id = self.place(running, dir, local.size)?;
        let parent_id = self.ensure_folders(running, &account_id, dir)?;
        tracing::info!(caminho = path, conta = %account_id, bytes = local.size, "enviando arquivo novo");
        let result = self.send(
            running,
            path,
            local,
            &account_id,
            Target::New {
                parent_id: &parent_id,
                name,
            },
        );
        let item = match result {
            Err(Failure::Conflict(_)) => {
                // Já existe na nuvem um item com esse nome que o índice ainda não conhece.
                return self.upload_conflict(running, path, local, &account_id, &parent_id);
            }
            other => other?,
        };
        self.finish_upload(running, path, local, &account_id, &item, false)
    }

    pub(super) fn upload_changed(
        &self,
        running: &Running,
        path: &str,
        local: &LocalItem,
    ) -> Outcome {
        let state = local.placeholder.as_ref().expect("placeholder");
        let Some((account_id, item_id, base)) = decode_blob_full(&state.blob) else {
            return Ok(());
        };
        // A alteração fica no disco e sobe quando a conta estiver pronta (A7).
        self.require_ready([account_id.as_str()])?;
        if self.adopt_move(running, path, local)? {
            return Ok(());
        }
        let row = self.synced_for(path, local)?;
        if plan::changed_is_partial(local, row.as_ref()) {
            tracing::debug!(
                caminho = path,
                "placeholder fora de sincronia sem conteúdo completo"
            );
            return Ok(());
        }
        let cloud = self.block_on(running, async {
            let token = self.token(&account_id).await?;
            match self.accounts.graph().item(&token, &item_id).await {
                Ok(item) => Ok(Some(item)),
                Err(GraphError::NotFound(_)) => Ok(None),
                Err(error) => Err(Failure::from(error)),
            }
        })?;
        let decision = plan::changed_file(path, local, row.as_ref(), base, cloud.as_ref(), || {
            self.local_hash(running, path)
        })?;
        let (dir, name) = split_path(path);
        match decision {
            Changed::UploadAsNew => {
                let parent_id = self.ensure_folders(running, &account_id, dir)?;
                let item = self.send(
                    running,
                    path,
                    local,
                    &account_id,
                    Target::New {
                        parent_id: &parent_id,
                        name,
                    },
                )?;
                self.finish_upload(running, path, local, &account_id, &item, true)
            }
            Changed::MarkSynced => {
                let cloud = cloud.expect("item da nuvem");
                running
                    .handle
                    .mark_synced(path, &entry_for(&account_id, &cloud))?;
                self.remember(running, synced_row(path, &account_id, &cloud, local))
            }
            Changed::Conflict => {
                let cloud = cloud.expect("item da nuvem");
                let parent_id = match cloud.parent_id() {
                    Some(parent) => parent.to_owned(),
                    None => self.ensure_folders(running, &account_id, dir)?,
                };
                self.upload_conflict(running, path, local, &account_id, &parent_id)
            }
            Changed::Replace => {
                let cloud = cloud.expect("item da nuvem");
                tracing::info!(caminho = path, conta = %account_id, bytes = local.size, "enviando alteração");
                let result = self.send(
                    running,
                    path,
                    local,
                    &account_id,
                    Target::Replace {
                        item_id: &item_id,
                        if_match: cloud.e_tag.as_deref(),
                    },
                );
                let item = match result {
                    Err(Failure::Conflict(_)) => {
                        // A nuvem mudou entre a leitura e o envio: olha de novo daqui a pouco.
                        self.retry_path(path, SETTLE);
                        return Ok(());
                    }
                    other => other?,
                };
                self.finish_upload(running, path, local, &account_id, &item, true)
            }
        }
    }

    /// Depois do envio: o índice já conhece o item e o arquivo vira placeholder sincronizado.
    /// Se o arquivo mudou durante o envio, fica para subir de novo.
    pub(super) fn finish_upload(
        &self,
        running: &Running,
        path: &str,
        before: &LocalItem,
        account_id: &str,
        item: &DriveItem,
        was_placeholder: bool,
    ) -> Outcome {
        let (dir, _) = split_path(path);
        let cloud_path = join(&self.cloud_dir(account_id, dir), &item.name);
        self.index
            .place(account_id, item, &cloud_path)
            .map_err(Failure::from)?;
        self.spend(account_id, item.size);
        self.state.lock().expect("lock").library_dirty = true;
        // Antes de converter: se o app parar aqui, a próxima abertura religa o arquivo ao item
        // em vez de enviar de novo como "(conflito PC)" (A3).
        let row = synced_row(path, account_id, item, before);
        self.index
            .record_synced(&row, now_unix())
            .map_err(Failure::from)?;
        let entry = entry_for(account_id, item);
        let now = running.handle.inspect(path)?;
        let unchanged = now.as_ref().is_some_and(|now| {
            now.size == before.size && now.modified_unix == before.modified_unix
        });
        if !unchanged {
            tracing::info!(caminho = path, "mudou durante o envio; sobe de novo");
            if !was_placeholder {
                running.handle.adopt(path, &entry.blob)?;
            }
            self.retry_path(path, SETTLE);
            return Ok(());
        }
        if was_placeholder {
            running.handle.mark_synced(path, &entry)?;
        } else {
            running.handle.convert(path, &entry)?;
        }
        self.remember(running, row)?;
        tracing::info!(
            caminho = path,
            conta = account_id,
            bytes = item.size,
            "arquivo na nuvem"
        );
        Ok(())
    }

    /// Já existe na nuvem outra versão com esse nome: a do computador sobe como
    /// "nome (conflito PC)" e o arquivo local passa a ter esse nome. A versão da nuvem volta a
    /// aparecer com o nome original.
    pub(super) fn upload_conflict(
        &self,
        running: &Running,
        path: &str,
        local: &LocalItem,
        account_id: &str,
        parent_id: &str,
    ) -> Outcome {
        let (dir, name) = split_path(path);
        let conflict = conflict_name(name);
        let conflict_path = join(dir, &conflict);
        if running.handle.inspect(&conflict_path)?.is_some() {
            return Err(Failure::Permanent(format!(
                "conflito: a nuvem tem outra versão e {conflict_path} já existe"
            )));
        }
        let item = self.send(
            running,
            path,
            local,
            account_id,
            Target::New {
                parent_id,
                name: &conflict,
            },
        )?;
        running.handle.rename_local(path, &conflict_path)?;
        let was_placeholder = local.placeholder.is_some();
        let renamed = LocalItem {
            name: conflict.clone(),
            ..local.clone()
        };
        self.finish_upload(
            running,
            &conflict_path,
            &renamed,
            account_id,
            &item,
            was_placeholder,
        )?;
        running.handle.refresh_dir(dir);
        self.problem(
            path,
            format!("a nuvem tinha outra versão; a do computador foi salva como {conflict}"),
        );
        Ok(())
    }
}
