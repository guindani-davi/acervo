//! `acervo-cli teste-escrita`: confere, contra o OneDrive de verdade, as chamadas de escrita que o
//! app usa (criar pasta, enviar pequeno e em blocos, trocar conteúdo com `If-Match`, conflito de
//! nome, renomear, mover e apagar). Tudo acontece em `<pasta-base>/_teste-acervo`, que no fim vai
//! para a lixeira do OneDrive.

use engine::{AccountService, EngineError};
use graph::{GraphError, UploadProgress};

/// Pasta descartável usada pelo teste.
pub const TEST_FOLDER: &str = "_teste-acervo";

/// Bloco do teste: o mesmo tamanho que o app usa (múltiplo de 320 KiB).
const CHUNK: usize = 32 * 320 * 1024;

struct Report {
    failures: u32,
}

impl Report {
    fn check(&mut self, ok: bool, what: &str, detail: impl std::fmt::Display) {
        if ok {
            println!("  ok    {what}");
        } else {
            self.failures += 1;
            println!("  FALHA {what}: {detail}");
        }
    }
}

fn graph_error(error: GraphError) -> EngineError {
    EngineError::Graph(error)
}

pub async fn run(service: &AccountService) -> Result<(), EngineError> {
    let graph = service.graph().clone();
    // A conta com mais espaço livre.
    let mut best: Option<(String, String, u64)> = None;
    for record in service.records() {
        let token = service.access_token(&record.id).await?;
        let drive = graph.drive(&token).await.map_err(graph_error)?;
        let remaining = drive.quota.map_or(0, |quota| quota.remaining);
        if best.as_ref().is_none_or(|(_, _, best)| remaining > *best) {
            best = Some((record.id.clone(), record.base_folder.clone(), remaining));
        }
    }
    let Some((account, base_folder, remaining)) = best else {
        println!("Nenhuma conta conectada.");
        return Ok(());
    };
    println!(
        "Conta com mais espaço livre: {} GB livres. Pasta de teste: {base_folder}/{TEST_FOLDER}",
        remaining >> 30
    );
    let token = service.access_token(&account).await?;
    let mut report = Report { failures: 0 };

    let base = graph
        .item_by_path(&token, &base_folder)
        .await
        .map_err(graph_error)?;
    let folder = graph
        .create_folder(&token, &base.id, TEST_FOLDER)
        .await
        .map_err(graph_error)?;
    report.check(folder.is_folder(), "cria a pasta de teste", "não é pasta");
    let again = graph.create_folder(&token, &base.id, TEST_FOLDER).await;
    report.check(
        again.as_ref().is_ok_and(|item| item.id == folder.id),
        "criar pasta que já existe devolve a mesma",
        format!("{again:?}"),
    );
    let sub = graph
        .create_folder(&token, &folder.id, "sub")
        .await
        .map_err(graph_error)?;

    // Pequeno, numa chamada só.
    let small = graph
        .upload_new(&token, &folder.id, "pequeno.txt", b"ola".to_vec())
        .await;
    report.check(
        small.as_ref().is_ok_and(|item| item.size == 3),
        "envia arquivo pequeno",
        format!("{small:?}"),
    );
    let small = small.map_err(graph_error)?;
    let duplicate = graph
        .upload_new(&token, &folder.id, "pequeno.txt", b"outro".to_vec())
        .await;
    report.check(
        matches!(duplicate, Err(GraphError::Conflict(_))),
        "arquivo novo com nome repetido é recusado (não sobrescreve)",
        format!("{duplicate:?}"),
    );

    // Trocar o conteúdo só na versão certa.
    let current = graph.item(&token, &small.id).await.map_err(graph_error)?;
    let old_tag = current.e_tag.clone();
    report.check(old_tag.is_some(), "o item vem com eTag", "sem eTag");
    let replaced = graph
        .upload_replace(
            &token,
            &small.id,
            b"ola de novo".to_vec(),
            old_tag.as_deref(),
        )
        .await;
    report.check(
        replaced.as_ref().is_ok_and(|item| item.size == 11),
        "troca o conteúdo com If-Match da versão atual",
        format!("{replaced:?}"),
    );
    let stale = graph
        .upload_replace(&token, &small.id, b"x".to_vec(), old_tag.as_deref())
        .await;
    report.check(
        matches!(stale, Err(GraphError::Conflict(_))),
        "troca com versão velha é recusada",
        format!("{stale:?}"),
    );

    // Grande, em blocos (dois blocos de 10 MB e um resto).
    let size = (CHUNK * 2 + 123_457) as u64;
    let content: Vec<u8> = (0..size).map(|index| (index % 251) as u8).collect();
    let session = graph
        .upload_session_new(&token, &folder.id, "grande.bin")
        .await
        .map_err(graph_error)?;
    let mut offset = 0u64;
    let mut done = None;
    while done.is_none() {
        let end = (offset as usize + CHUNK).min(content.len());
        let result = graph
            .upload_chunk(
                &session.upload_url,
                offset,
                size,
                content[offset as usize..end].to_vec(),
            )
            .await
            .map_err(graph_error)?;
        match result {
            UploadProgress::Next(next) => {
                if offset == 0 {
                    // Continuar depois: a sessão diz onde parou.
                    let status = graph.upload_status(&session.upload_url).await;
                    report.check(
                        status
                            .as_ref()
                            .is_ok_and(|status| status.next_offset() == Some(next)),
                        "a sessão informa onde o envio parou",
                        format!("{status:?}"),
                    );
                }
                offset = next;
            }
            UploadProgress::Done(item) => done = Some(*item),
        }
    }
    let big = done.expect("terminou");
    report.check(
        big.size == size,
        "envia arquivo grande em blocos",
        format!("tamanho {} em vez de {size}", big.size),
    );
    let session = graph
        .upload_session_new(&token, &folder.id, "grande.bin")
        .await;
    let mut blocked = matches!(session, Err(GraphError::Conflict(_)));
    if let Ok(session) = &session {
        // O OneDrive pode só recusar no último bloco.
        let result = graph
            .upload_chunk(&session.upload_url, 0, 3, b"abc".to_vec())
            .await;
        blocked = matches!(result, Err(GraphError::Conflict(_)));
        graph.cancel_upload(&session.upload_url).await;
    }
    report.check(
        blocked,
        "sessão para nome repetido é recusada (não sobrescreve)",
        format!("{session:?}"),
    );

    // Renomear e mover.
    let moved = graph
        .move_item(&token, &small.id, Some("renomeado.txt"), Some(&sub.id))
        .await;
    report.check(
        moved
            .as_ref()
            .is_ok_and(|item| item.name == "renomeado.txt" && item.parent_id() == Some(&*sub.id)),
        "renomeia e move para outra pasta",
        format!("{moved:?}"),
    );
    let renamed_folder = graph
        .move_item(&token, &sub.id, Some("sub renomeada"), None)
        .await;
    report.check(
        renamed_folder
            .as_ref()
            .is_ok_and(|item| item.name == "sub renomeada"),
        "renomeia pasta",
        format!("{renamed_folder:?}"),
    );
    let clash = graph
        .move_item(&token, &big.id, Some("sub renomeada"), None)
        .await;
    report.check(
        matches!(clash, Err(GraphError::Conflict(_))),
        "renomear para nome que já existe é recusado",
        format!("{clash:?}"),
    );

    // Apagar (vai para a lixeira do OneDrive).
    let deleted = graph.delete_item(&token, &folder.id).await;
    report.check(
        deleted.is_ok(),
        "apaga a pasta de teste",
        format!("{deleted:?}"),
    );
    let gone = graph.item(&token, &folder.id).await;
    report.check(
        matches!(gone, Err(GraphError::NotFound(_))),
        "a pasta sumiu",
        format!("{gone:?}"),
    );
    let twice = graph.delete_item(&token, &folder.id).await;
    report.check(
        twice.is_ok(),
        "apagar de novo não é erro",
        format!("{twice:?}"),
    );

    if report.failures == 0 {
        println!("Tudo certo. A pasta de teste está na lixeira do OneDrive.");
        Ok(())
    } else {
        Err(EngineError::Config(format!(
            "{} verificações falharam",
            report.failures
        )))
    }
}
