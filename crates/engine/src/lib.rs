//! Núcleo do Acervo, independente de sistema operacional e de interface.
//!
//! Na fase 0: contas conectadas ([`accounts`]), configuração em disco ([`config`]) e refresh
//! tokens guardados no cofre do sistema ([`tokens`]). Os tipos de [`dto`] são os que a interface
//! recebe, exportados para TypeScript pelo `ts-rs`.

pub mod accounts;
pub mod config;
pub mod dto;
pub mod error;
pub mod paths;
pub mod tokens;

pub use accounts::AccountService;
pub use error::{EngineError, Result};
