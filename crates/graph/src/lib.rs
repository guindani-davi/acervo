//! Acesso ao OneDrive pessoal pelo Microsoft Graph.
//!
//! - [`auth`]: login OAuth 2.0 (código de autorização + PKCE) no endpoint `consumers`, com o
//!   código recebido numa porta local ([`loopback`]).
//! - [`client`]: chamadas ao Graph com o access token de uma conta.

pub mod auth;
pub mod client;
pub mod error;
pub mod loopback;
pub mod models;

pub use auth::{AuthConfig, AuthorizationRequest, OAuthClient, TokenSet};
pub use client::{GraphClient, SIMPLE_UPLOAD_MAX, UploadProgress};
pub use error::GraphError;
pub use models::{DeltaPage, Drive, DriveItem, Hashes, Quota, UploadSession, User};
