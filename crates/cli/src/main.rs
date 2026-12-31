//! `acervo-cli`: as mesmas operações do app, pela linha de comando.

use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, Subcommand};

mod write_test;
use engine::accounts::LOGIN_TIMEOUT;
use engine::dto::{AccountStatus, AccountSummary, SyncState, SyncStatus};
use engine::paths::AppPaths;
use engine::sync::SyncObserver;
use engine::{AccountService, Engine, EngineError};

#[derive(Parser)]
#[command(name = "acervo-cli", version, about = "Diagnóstico do Acervo")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Lista as contas conectadas, com situação e espaço
    Accounts,
    /// Conecta uma conta (abre o navegador)
    Login,
    /// Desconecta uma conta (pelo e-mail ou ID)
    Logout { account: String },
    /// Lista uma pasta da conta, relativa à pasta-base
    Ls {
        account: String,
        #[arg(default_value = "")]
        path: String,
    },
    /// Atualiza o índice com as mudanças de todas as contas
    Sync,
    /// Lista uma pasta do acervo unificado (do índice, sem consultar o OneDrive)
    Tree {
        #[arg(default_value = "")]
        path: String,
    },
    /// Busca por nome no acervo inteiro
    Find { query: Vec<String> },
    /// Caminhos que existem em mais de uma conta
    Collisions,
    /// Números do índice por conta, incluindo quantos arquivos trouxeram cada hash
    Stats,
    /// Conecta a pasta do Acervo no Explorer até Ctrl-C (só Windows; feche o app antes)
    Mount,
    /// Desfaz o registro da pasta do Acervo no Windows
    Unmount,
    /// Quanto do acervo está no computador, e o limite do cache
    Cache,
    /// "Sempre manter neste dispositivo" (caminho relativo ao acervo; o app baixa se estiver aberto)
    Fixar { path: String },
    /// "Liberar espaço" (caminho relativo ao acervo; o app libera se estiver aberto)
    Liberar { path: String },
    /// O que falta ir para a nuvem: arquivos novos ou alterados, renomear e apagar. Com
    /// `confirmar` ou `restaurar`, responde às exclusões em massa (como os botões do Início)
    Fila { acao: Option<String> },
    /// Confere o registro do que está sincronizado: operações com erro, item em mais de um
    /// caminho, caminho diferente do índice e cópias "(conflito PC)". Só lê
    Verificar,
    /// Testa a escrita no OneDrive numa pasta descartável (`_teste-acervo`, que vai para a lixeira)
    TesteEscrita,
}

/// Mostra o andamento da sincronização no terminal.
struct Progress;

impl SyncObserver for Progress {
    fn status_changed(&self, status: &SyncStatus) {
        match &status.state {
            SyncState::Syncing { items_seen, resync } if *items_seen > 0 => {
                let what = if *resync { " (ressincronizando)" } else { "" };
                eprintln!("{}: {items_seen} itens lidos{what}…", status.email)
            }
            SyncState::Syncing { resync: true, .. } => eprintln!(
                "{}: ressincronizando; os arquivos da conta ficam como estão até o fim…",
                status.email
            ),
            SyncState::Syncing { .. } => eprintln!("{}: sincronizando…", status.email),
            SyncState::Idle => eprintln!("{}: em dia", status.email),
            SyncState::NeedsLogin => eprintln!("{}: precisa entrar de novo", status.email),
            SyncState::BaseMissing {
                moved_to: Some(path),
            } => eprintln!(
                "{}: a pasta-base agora está em {path}; os arquivos da conta ficam parados",
                status.email
            ),
            SyncState::BaseMissing { moved_to: None } => eprintln!(
                "{}: a pasta-base não existe; os arquivos da conta ficam parados",
                status.email
            ),
            SyncState::Error { message } => eprintln!("{}: erro: {message}", status.email),
        }
    }

    fn library_changed(&self) {}
}

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();
    match run(Cli::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("erro: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> Result<(), EngineError> {
    let paths = AppPaths::system()
        .ok_or_else(|| EngineError::Config("pasta de configuração não encontrada".into()))?;
    let engine = Engine::for_system(&paths, Arc::new(Progress))?;
    let service = &*engine.accounts;

    match cli.command {
        Command::Accounts => {
            let accounts = service.list_accounts().await;
            if accounts.is_empty() {
                println!("Nenhuma conta conectada. Use `acervo-cli login`.");
            }
            for account in accounts {
                print_account(&account);
            }
        }
        Command::Login => {
            println!("Abrindo o navegador para o login…");
            let account = service
                .add_account(
                    |url| {
                        println!("Se o navegador não abrir, acesse:\n{url}");
                        open::that(url.as_str())
                    },
                    LOGIN_TIMEOUT,
                )
                .await?;
            print_account(&account);
        }
        Command::Logout { account } => {
            let id = resolve(service, &account).await?;
            engine.remove_account(&id).await?;
            println!("Conta desconectada.");
        }
        Command::Ls { account, path } => {
            let id = resolve(service, &account).await?;
            let listing = service.list_folder(&id, &path).await?;
            for entry in listing.entries {
                if entry.is_folder {
                    println!(
                        "{:>12}  {}/",
                        format!("{} itens", entry.child_count.unwrap_or(0)),
                        entry.name
                    );
                } else {
                    println!("{:>12}  {}", format_size(entry.size), entry.name);
                }
            }
        }
        Command::Sync => engine.sync.sync_all().await,
        Command::Tree { path } => {
            let listing = engine.library.list(&path)?;
            for entry in listing.entries {
                let size = format_size(entry.size);
                let accounts = emails(&listing.accounts, &entry.accounts);
                let mark = if entry.collision { "  ! colisão" } else { "" };
                let slash = if entry.is_folder { "/" } else { "" };
                println!("{size:>10}  {}{slash}  [{accounts}]{mark}", entry.name);
            }
        }
        Command::Find { query } => {
            let results = engine.library.search(&query.join(" "))?;
            for entry in &results.entries {
                let slash = if entry.is_folder { "/" } else { "" };
                println!("{:>10}  {}{slash}", format_size(entry.size), entry.path);
            }
            if results.truncated {
                println!("(mostrando os {} primeiros)", results.entries.len());
            }
        }
        Command::Collisions => {
            let report = engine.library.collisions()?;
            if report.collisions.is_empty() {
                println!("Nenhum caminho repetido entre as contas.");
            }
            for collision in report.collisions {
                println!("{}", collision.path);
                for item in collision.items {
                    let kind = if item.is_folder { "pasta" } else { "arquivo" };
                    let email = emails(&report.accounts, std::slice::from_ref(&item.account_id));
                    println!("    {email}: {kind}, {}", format_size(item.size));
                }
            }
        }
        Command::Mount => {
            let path = engine.mount_path();
            let runtime = tokio::runtime::Handle::current();
            let mounting = engine.clone();
            tokio::task::spawn_blocking(move || mounting.start_mount(runtime, String::new()))
                .await
                .map_err(|error| EngineError::Config(error.to_string()))?;
            match engine.mount_status() {
                engine::dto::MountStatus::Active { .. } => {
                    println!("Pasta conectada em {}. Ctrl-C para sair.", path.display());
                    let _ = tokio::signal::ctrl_c().await;
                    engine.stop_mount();
                }
                engine::dto::MountStatus::Unsupported => {
                    return Err(EngineError::Config(
                        "a pasta sob demanda só existe no Windows".into(),
                    ));
                }
                engine::dto::MountStatus::Error { message, .. } => {
                    return Err(EngineError::Config(message));
                }
                engine::dto::MountStatus::Off => {}
            }
        }
        Command::Unmount => {
            mount::unregister(&engine.mount_path())
                .map_err(|error| EngineError::Config(error.to_string()))?;
            println!("Registro desfeito. Arquivos baixados continuam na pasta.");
        }
        Command::Cache => {
            let fs = engine::local::OfflineFs {
                root: engine.mount_path(),
            };
            let downloads = engine.index.last_downloads()?;
            let mut files = engine::local::cached_files(&fs, &downloads);
            let usage = engine::local::usage(&files);
            let limit = engine.config.get().cache_limit_bytes();
            println!(
                "Cache: {} de {} · fixados: {} · {} arquivos no computador",
                format_size(usage.cached),
                format_size(limit),
                format_size(usage.pinned),
                usage.files
            );
            files.sort_by_key(|file| std::cmp::Reverse(file.on_disk));
            for file in files.iter().take(20) {
                let mark = if file.pinned { "  (fixado)" } else { "" };
                println!("{:>10}  {}{mark}", format_size(file.on_disk), file.path);
            }
        }
        Command::Fixar { path } => {
            mount::set_pin(&engine.local_path(&path), mount::Pin::Pinned)
                .map_err(|error| EngineError::Config(error.to_string()))?;
            println!("Marcado para ficar no computador. O Acervo baixa enquanto estiver aberto.");
        }
        Command::Liberar { path } => {
            mount::set_pin(&engine.local_path(&path), mount::Pin::Unpinned)
                .map_err(|error| EngineError::Config(error.to_string()))?;
            println!("Marcado para liberar espaço. O Acervo libera enquanto estiver aberto.");
        }
        Command::Fila { acao: Some(acao) } => {
            let held: Vec<_> = engine
                .index
                .ops()?
                .into_iter()
                .filter(|op| op.held)
                .collect();
            match acao.as_str() {
                "confirmar" => {
                    let ids: Vec<i64> = held.iter().map(|op| op.id).collect();
                    engine.index.hold_ops(&ids, false)?;
                    println!("{} exclusões confirmadas; o app apaga na nuvem.", ids.len());
                }
                "restaurar" => {
                    for op in &held {
                        engine.index.finish_op(op.id)?;
                    }
                    println!(
                        "{} exclusões desfeitas; os itens voltam ao abrir a pasta.",
                        held.len()
                    );
                }
                other => {
                    return Err(EngineError::Config(format!(
                        "ação desconhecida: {other} (use confirmar ou restaurar)"
                    )));
                }
            }
        }
        Command::Fila { acao: None } => {
            let fs = engine::local::OfflineFs {
                root: engine.mount_path(),
            };
            let ignore =
                engine::write_rules::IgnoreList::new(&engine.config.get().ignore_patterns());
            let files = engine::writer::local_changes(&fs, &ignore);
            let ops = engine.index.ops()?;
            if files.is_empty() && ops.is_empty() {
                println!("Nada esperando para ir à nuvem.");
            }
            if !files.is_empty() {
                println!("Arquivos para enviar ({}):", files.len());
                for path in files.iter().take(50) {
                    println!("  {path}");
                }
                if files.len() > 50 {
                    println!("  … e mais {}", files.len() - 50);
                }
            }
            for op in &ops {
                let action = match (&op.kind, &op.target) {
                    (engine::index::WriteOpKind::Rename, Some(target)) => {
                        format!("renomear {} → {target}", op.path)
                    }
                    (engine::index::WriteOpKind::Rename, None) => format!("renomear {}", op.path),
                    (engine::index::WriteOpKind::Delete, _) => format!("apagar {}", op.path),
                };
                let state = if op.held {
                    "  (esperando confirmação na tela Início)".to_owned()
                } else {
                    op.last_error
                        .as_ref()
                        .map(|error| format!("  (falhou {}×: {error})", op.attempts))
                        .unwrap_or_default()
                };
                println!("{action}{state}");
            }
        }
        Command::Verificar => {
            let failing: Vec<_> = engine
                .index
                .ops()?
                .into_iter()
                .filter(|op| op.last_error.is_some())
                .collect();
            let check = engine.index.check_synced()?;
            for op in &failing {
                let target = op
                    .target
                    .as_deref()
                    .map(|target| format!(" → {target}"))
                    .unwrap_or_default();
                println!(
                    "Operação com erro: {}{target} (falhou {}×: {})",
                    op.path,
                    op.attempts,
                    op.last_error.as_deref().unwrap_or_default()
                );
            }
            for paths in &check.duplicated {
                println!(
                    "Item registrado em mais de um caminho: {}",
                    paths.join(" | ")
                );
            }
            for (synced, indexed) in &check.misplaced {
                println!("Registro em {synced}, mas o item está em {indexed}");
            }
            for path in &check.conflicts {
                println!("Cópia de conflito na nuvem: {path}");
            }
            if failing.is_empty() && check == engine::index::SyncedCheck::default() {
                println!("Tudo em ordem.");
            }
        }
        Command::TesteEscrita => write_test::run(service).await?,
        Command::Stats => {
            let overview = engine.library.overview()?;
            for account in &overview.accounts {
                println!(
                    "{}: {} arquivos, {} pastas, {}  (hashes: crc32 {}, sha1 {}, quickXor {})",
                    account.email,
                    account.files,
                    account.folders,
                    format_size(account.size),
                    account.with_crc32,
                    account.with_sha1,
                    account.with_quick_xor
                );
            }
            println!(
                "Total: {} arquivos, {} · {} colisões",
                overview.files,
                format_size(overview.size),
                overview.collisions
            );
        }
    }
    Ok(())
}

fn emails(accounts: &[engine::dto::AccountRef], ids: &[String]) -> String {
    ids.iter()
        .map(|id| {
            accounts
                .iter()
                .find(|account| &account.id == id)
                .map_or(id.as_str(), |account| account.email.as_str())
        })
        .collect::<Vec<_>>()
        .join(", ")
}

async fn resolve(service: &AccountService, account: &str) -> Result<String, EngineError> {
    service
        .list_accounts()
        .await
        .into_iter()
        .find(|summary| summary.id == account || summary.email.eq_ignore_ascii_case(account))
        .map(|summary| summary.id)
        .ok_or(EngineError::AccountNotFound)
}

fn print_account(account: &AccountSummary) {
    let status = match &account.status {
        AccountStatus::Ready => "ok".to_owned(),
        AccountStatus::NeedsLogin => "precisa entrar de novo".to_owned(),
        AccountStatus::Unavailable { message } => format!("indisponível: {message}"),
    };
    let quota = account
        .quota
        .map(|quota| {
            format!(
                "{} de {}",
                format_size(quota.used),
                format_size(quota.total)
            )
        })
        .unwrap_or_default();
    println!(
        "{}  [{}]  {}  pasta-base: {}",
        account.email, status, quota, account.base_folder
    );
}

fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}
