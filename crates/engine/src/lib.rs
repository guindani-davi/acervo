//! Núcleo do Acervo, independente de sistema operacional e de interface.
//!
//! - contas conectadas ([`accounts`]), configuração em disco ([`config`]) e refresh tokens no
//!   cofre do sistema ([`tokens`]);
//! - o índice local em SQLite ([`index`]), mantido pelo delta do OneDrive ([`sync`]) e lido como
//!   um acervo só ([`library`]);
//! - [`runtime::Engine`] junta tudo para o app e a CLI.
//!
//! Os tipos de [`dto`] são os que a interface recebe, exportados para TypeScript pelo `ts-rs`.

pub mod accounts;
pub mod activity;
pub mod cache;
pub mod config;
pub mod dto;
pub mod error;
pub mod hash;
pub mod index;
pub mod library;
pub mod local;
pub mod mount_backend;
pub mod paths;
pub mod plan;
pub mod runtime;
pub mod sync;
pub mod tokens;
pub mod write_rules;
pub mod writer;

pub use accounts::AccountService;
pub use error::{EngineError, Result};
pub use runtime::Engine;
