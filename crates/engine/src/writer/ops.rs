//! Renomear, mover e apagar guardados, e os movimentos que o Windows não avisou: executa as
//! decisões de [`crate::plan`] conferindo o disco antes de mexer na nuvem.

use mount::LocalItem;

use super::failure::{Failure, Outcome};
use super::{OP_SETTLE_SECS, Running, WriteService, entry_for, join, now_unix, synced_row};
use crate::index::{NewWriteOp, WriteOp, WriteOpKind, key};
use crate::mount_backend::decode_blob_full;
use crate::plan::{self, Delete, Move, NextOp, OpFailure, Rename};
use crate::write_rules::split_path;

impl WriteService {
    /// Atende a próxima operação guardada que estiver pronta ([`plan::next_op`]). Devolve se
    /// havia alguma.
    pub(super) fn tick_ops(&self, running: &Running) -> bool {
        let Ok(mut ops) = self.index.ops() else {
            return false;
        };
        // Exclusões novas: antes de apagar algo na nuvem, confere se o item não foi só movido
        // sem aviso (o arquivo continua no disco em outro lugar).
        let deletes_now: Vec<i64> = ops
            .iter()
            .filter(|op| op.kind == WriteOpKind::Delete)
            .map(|op| op.id)
            .collect();
        let scan = {
            let mut state = self.state.lock().expect("lock");
            let changed =
                !deletes_now.is_empty() && state.move_scan_for.as_ref() != Some(&deletes_now);
            if changed {
                state.move_scan_for = Some(deletes_now);
            }
            changed
        };
        if scan {
            self.adopt_unseen_moves(running);
            ops = match self.index.ops() {
                Ok(ops) => ops,
                Err(_) => return false,
            };
            let ids = ops
                .iter()
                .filter(|op| op.kind == WriteOpKind::Delete)
                .map(|op| op.id)
                .collect();
            self.state.lock().expect("lock").move_scan_for = Some(ids);
        }
        let confirmed = self.index.confirmed_ops().unwrap_or_default();
        let uploading: Vec<String> = self
            .state
            .lock()
            .expect("lock")
            .uploading
            .iter()
            .map(|(path, _)| path.clone())
            .collect();
        let next = plan::next_op(
            &ops,
            &confirmed,
            &uploading,
            now_unix(),
            OP_SETTLE_SECS,
            |op| self.delete_size(op),
        );
        let op = match next {
            NextOp::Idle => return false,
            NextOp::Hold { ids, files, bytes } => {
                let _ = self.index.hold_ops(&ids, true);
                tracing::warn!(
                    arquivos = files,
                    bytes,
                    "exclusão em massa: esperando confirmação na tela Início"
                );
                self.publish();
                return true;
            }
            NextOp::Run(id) => match ops.iter().find(|op| op.id == id) {
                Some(op) => op,
                None => return false,
            },
        };
        let label = op.target.clone().unwrap_or_else(|| op.path.clone());
        self.state.lock().expect("lock").current_op = Some(label.clone());
        self.publish();
        let result = match op.kind {
            WriteOpKind::Rename => self.apply_rename(running, op),
            WriteOpKind::Delete => self.apply_delete(running, op),
        };
        self.state.lock().expect("lock").current_op = None;
        match result {
            Ok(()) => {
                let _ = self.index.finish_op(op.id);
                for inner in plan::covered_deletes(&ops, op) {
                    let _ = self.index.finish_op(inner);
                }
                self.solved(&label);
            }
            Err(Failure::Waiting(reason)) => {
                // A conta não está pronta: tenta de novo depois, sem virar problema nem contar
                // como tentativa.
                tracing::debug!(caminho = %label, motivo = %reason, "operação espera a conta");
                let _ =
                    self.index
                        .postpone_op(op.id, &reason, now_unix() + plan::ACCOUNT_WAIT_SECS);
            }
            Err(failure) => match plan::op_failure(op.kind, failure.kind(), op.attempts) {
                OpFailure::Drop => {
                    let _ = self.index.finish_op(op.id);
                    self.problem(&label, failure.message());
                }
                OpFailure::Retry {
                    wait,
                    report,
                    rename_again,
                } => {
                    let mut message = failure.message();
                    if rename_again {
                        message.push_str("; renomeie de novo no computador");
                    }
                    let _ = self.index.retry_op(op.id, &message, now_unix() + wait);
                    if report {
                        self.problem(&label, message);
                    }
                }
            },
        }
        self.publish();
        true
    }

    /// Quantos arquivos e bytes uma exclusão tira da nuvem.
    pub(super) fn delete_size(&self, op: &WriteOp) -> (u64, u64) {
        if let (Some(account), Some(item)) = (&op.account_id, &op.item_id) {
            return match self.index.item(account, item) {
                Ok(Some(found)) => (1, found.size),
                _ => (1, 0),
            };
        }
        self.index
            .items_at(&op.path)
            .unwrap_or_default()
            .iter()
            .filter(|item| item.is_folder == op.is_folder)
            .map(|item| {
                self.index
                    .subtree_size(&item.account_id, &item.id)
                    .unwrap_or((1, item.size))
            })
            .fold((0, 0), |(files, bytes), (f, b)| (files + f, bytes + b))
    }

    /// Os itens da nuvem atingidos por uma operação: o do placeholder (arquivo) ou os de todas as
    /// contas com esse caminho (pasta).
    pub(super) fn op_items(&self, op: &WriteOp) -> Vec<(String, String)> {
        if let (Some(account), Some(item)) = (&op.account_id, &op.item_id) {
            return vec![(account.clone(), item.clone())];
        }
        self.index
            .items_at(&op.path)
            .unwrap_or_default()
            .into_iter()
            .filter(|item| item.is_folder == op.is_folder)
            .map(|item| (item.account_id, item.id))
            .collect()
    }

    pub(super) fn apply_rename(&self, running: &Running, op: &WriteOp) -> Outcome {
        let target = op.target.as_deref().unwrap_or_default();
        // O Windows aprovou, mas o renomear pode ter falhado ou sido desfeito.
        let items = self.op_items(op);
        // Com o índice da conta incompleto, o item pode estar em outro lugar na nuvem (A7).
        self.require_ready(items.iter().map(|(account, _)| account.as_str()))?;
        let local = running.handle.inspect(target)?;
        let source_present =
            key(target) != key(&op.path) && running.handle.inspect(&op.path)?.is_some();
        let (new_name, new_dir) = match plan::rename(
            op,
            local.is_some(),
            source_present,
            !items.is_empty(),
        ) {
            Rename::NotDone => {
                tracing::info!(de = %op.path, para = target, "renomear não aconteceu no disco; ignorado");
                return Ok(());
            }
            Rename::StillThere => {
                tracing::info!(de = %op.path, para = target, "o item continua no lugar; ignorado");
                return Ok(());
            }
            Rename::UploadUnderNewName => {
                self.note_changed(target);
                return Ok(());
            }
            Rename::Move { new_name, new_dir } => (new_name, new_dir),
        };
        let local = local.expect("destino no disco");
        let (to_dir, _) = split_path(target);
        for (account_id, item_id) in &items {
            let new_parent = match &new_dir {
                Some(dir) => Some(self.ensure_folders(running, account_id, dir)?),
                None => None,
            };
            let item = self.block_on(running, async {
                let token = self.token(account_id).await?;
                Ok::<_, Failure>(
                    self.accounts
                        .graph()
                        .move_item(&token, item_id, new_name.as_deref(), new_parent.as_deref())
                        .await?,
                )
            })?;
            if op.is_folder {
                // Nome e pai novos da pasta; os caminhos de tudo dentro dela saem disso.
                self.index
                    .apply(account_id, std::slice::from_ref(&item))
                    .map_err(Failure::from)?;
                self.index
                    .rebuild_account_paths(account_id)
                    .map_err(Failure::from)?;
                self.index
                    .move_synced(&op.path, target)
                    .map_err(Failure::from)?;
            } else {
                let cloud_path = join(&self.cloud_dir(account_id, to_dir), &item.name);
                self.index
                    .place(account_id, &item, &cloud_path)
                    .map_err(Failure::from)?;
                self.index
                    .move_synced(&op.path, target)
                    .map_err(Failure::from)?;
                // A nuvem pode ter mudado a data: o placeholder acompanha, sem liberar nada.
                // Renomear tira a marca de sincronizado; o conteúdo é conferido antes de voltar.
                let row = self.synced_for(target, &local)?;
                if plan::synced_after_rename(target, &local, row.as_ref(), &item, || {
                    self.local_hash(running, target)
                })? {
                    running
                        .handle
                        .mark_synced(target, &entry_for(account_id, &item))?;
                    self.remember(running, synced_row(target, account_id, &item, &local))?;
                }
            }
        }
        self.state.lock().expect("lock").library_dirty = true;
        tracing::info!(de = %op.path, para = target, "renomeado na nuvem");
        Ok(())
    }

    pub(super) fn apply_delete(&self, running: &Running, op: &WriteOp) -> Outcome {
        let items = self.op_items(op);
        // "Item que o índice não conhece não é apagado" só vale com o índice da conta completo.
        self.require_ready(items.iter().map(|(account, _)| account.as_str()))?;
        let present = running.handle.inspect(&op.path)?.is_some();
        let mut known = Vec::with_capacity(items.len());
        for (account_id, item_id) in &items {
            known.push(
                self.index
                    .item(account_id, item_id)
                    .map_err(Failure::from)?
                    .is_some(),
            );
        }
        let chosen = match plan::delete(present, &known) {
            Delete::StillThere => {
                tracing::info!(caminho = %op.path, "o item continua no disco; exclusão ignorada");
                return Ok(());
            }
            Delete::Items(chosen) => chosen,
        };
        if chosen.len() < items.len() {
            tracing::info!(caminho = %op.path, "o item não está mais no acervo; nada a apagar");
        }
        for index in &chosen {
            let (account_id, item_id) = &items[*index];
            self.block_on(running, async {
                let token = self.token(account_id).await?;
                Ok::<_, Failure>(self.accounts.graph().delete_item(&token, item_id).await?)
            })?;
            self.index
                .forget_item(account_id, item_id)
                .map_err(Failure::from)?;
        }
        self.index.forget_synced(&op.path).map_err(Failure::from)?;
        if !chosen.is_empty() {
            self.state.lock().expect("lock").library_dirty = true;
            tracing::info!(caminho = %op.path, "apagado na nuvem (vai para a lixeira do OneDrive)");
        }
        Ok(())
    }

    /// Placeholders de arquivo fora do caminho que o índice conhece para o item deles: foram
    /// movidos ou renomeados sem o Windows avisar (com o app fechado ou desconectado). Cada um
    /// vira um renomear na nuvem, e as exclusões pendentes do mesmo item caem. Sem isso, apagar
    /// o "duplicado" que volta no lugar antigo apagaria o item da nuvem do arquivo movido.
    pub(super) fn adopt_unseen_moves(&self, running: &Running) {
        let ignore = self.ignore_list();
        let mut pending = vec![String::new()];
        let mut adopted = 0;
        while let Some(dir) = pending.pop() {
            let Ok(children) = running.handle.scan(&dir) else {
                continue;
            };
            for child in children {
                let path = join(&dir, &child.name);
                if ignore.is_ignored(&path) {
                    continue;
                }
                if child.is_folder {
                    pending.push(path);
                    continue;
                }
                match self.adopt_move(running, &path, &child) {
                    Ok(true) => adopted += 1,
                    Ok(false) => {}
                    Err(error) => {
                        tracing::warn!(caminho = %path, erro = %error.message(), "movimento não anotado")
                    }
                }
            }
        }
        if adopted > 0 {
            tracing::info!(
                arquivos = adopted,
                "movimentos sem aviso do Windows anotados para a nuvem"
            );
            self.wake.notify_all();
            self.publish();
        }
    }

    /// Um placeholder cujo item o índice conhece em outro caminho ([`plan::unseen_move`]): anota
    /// o renomear na nuvem (do caminho do índice para este), tira o duplicado que o Windows tenha
    /// recriado no lugar antigo e descarta as exclusões do mesmo item. Devolve se era um
    /// movimento.
    pub(super) fn adopt_move(
        &self,
        running: &Running,
        path: &str,
        local: &LocalItem,
    ) -> Result<bool, Failure> {
        let Some(state) = &local.placeholder else {
            return Ok(false);
        };
        let Some((account_id, item_id, _)) = decode_blob_full(&state.blob) else {
            return Ok(false);
        };
        // Com o índice da conta incompleto, "o índice tem o item em outro caminho" pode ser só
        // o índice velho: fica para quando a conta estiver pronta (A7).
        if !self.gate().ready(&account_id) {
            return Ok(false);
        }
        let Some(known) = self
            .index
            .item(&account_id, &item_id)
            .map_err(Failure::from)?
            .filter(|known| plan::is_unseen_move(path, known))
        else {
            return Ok(false);
        };
        let ops = self.index.ops().map_err(Failure::from)?;
        let taken = !self.index.items_at(path).map_err(Failure::from)?.is_empty();
        let old = running.handle.inspect(&known.path)?;
        let (remove_duplicate, drop) = match plan::unseen_move(
            path,
            &account_id,
            &item_id,
            &known,
            &ops,
            taken,
            old.as_ref(),
        ) {
            Move::AlreadyQueued => return Ok(false),
            Move::TargetTaken => {
                tracing::warn!(de = %known.path, para = path, "movimento sem aviso para um nome já usado; ignorado");
                return Ok(false);
            }
            Move::OldPlaceTaken => {
                tracing::warn!(de = %known.path, para = path, "o lugar antigo tem outro arquivo; movimento ignorado");
                return Ok(false);
            }
            Move::Adopt {
                remove_duplicate,
                drop,
            } => (remove_duplicate, drop),
        };
        if remove_duplicate {
            crate::local::LocalFs::remove(running.handle.as_ref(), &known.path)?;
        }
        for id in drop {
            self.index.finish_op(id).map_err(Failure::from)?;
        }
        self.index
            .push_op(&NewWriteOp {
                kind: WriteOpKind::Rename,
                path: &known.path,
                target: Some(path),
                is_folder: false,
                account_id: Some(&account_id),
                item_id: Some(&item_id),
                at: now_unix(),
            })
            .map_err(Failure::from)?;
        tracing::info!(de = %known.path, para = path, "movido sem aviso do Windows; anotado para a nuvem");
        Ok(true)
    }
}
