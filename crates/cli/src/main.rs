//! `acervo-cli`: as mesmas operações da tela Contas, pela linha de comando.

use std::process::ExitCode;

use clap::{Parser, Subcommand};
use engine::accounts::LOGIN_TIMEOUT;
use engine::dto::{AccountStatus, AccountSummary};
use engine::paths::AppPaths;
use engine::{AccountService, EngineError};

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
    let service = AccountService::for_system(&paths)?;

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
            let id = resolve(&service, &account).await?;
            service.remove_account(&id).await?;
            println!("Conta desconectada.");
        }
        Command::Ls { account, path } => {
            let id = resolve(&service, &account).await?;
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
    }
    Ok(())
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
