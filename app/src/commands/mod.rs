//! Commands chamados pela interface (`ui/src/app/**/implementations/*.tauri-api.ts`).

use engine::dto::CommandError;

pub mod accounts;
pub mod library;
pub mod mount;

pub(crate) type CommandResult<T> = Result<T, CommandError>;
