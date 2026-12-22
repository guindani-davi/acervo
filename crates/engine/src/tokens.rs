//! Onde ficam os refresh tokens: no cofre do sistema (Gerenciador de Credenciais no Windows),
//! nunca em arquivo de texto.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::error::{EngineError, Result};

const SERVICE: &str = "Acervo";

/// O Gerenciador de Credenciais limita cada segredo a 2560 bytes, e refresh tokens de contas
/// pessoais podem passar disso. O token é dividido em partes menores.
const CHUNK_LEN: usize = 1000;

pub trait TokenStore: Send + Sync {
    fn load(&self, account_id: &str) -> Result<Option<String>>;
    fn save(&self, account_id: &str, refresh_token: &str) -> Result<()>;
    fn delete(&self, account_id: &str) -> Result<()>;
}

/// Cofre do sistema via `keyring`. Entrada `<conta>` guarda o número de partes; `<conta>#<n>`
/// guarda cada parte.
#[derive(Debug, Default)]
pub struct KeyringTokenStore;

impl KeyringTokenStore {
    fn entry(name: &str) -> Result<keyring::Entry> {
        keyring::Entry::new(SERVICE, name).map_err(credentials_error)
    }

    fn read(name: &str) -> Result<Option<String>> {
        match Self::entry(name)?.get_password() {
            Ok(value) => Ok(Some(value)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(credentials_error(error)),
        }
    }

    fn remove(name: &str) -> Result<()> {
        match Self::entry(name)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(credentials_error(error)),
        }
    }

    fn chunk_count(account_id: &str) -> Result<usize> {
        Ok(Self::read(account_id)?
            .and_then(|count| count.parse().ok())
            .unwrap_or(0))
    }
}

impl TokenStore for KeyringTokenStore {
    fn load(&self, account_id: &str) -> Result<Option<String>> {
        let count = Self::chunk_count(account_id)?;
        if count == 0 {
            return Ok(None);
        }
        let mut token = String::new();
        for index in 0..count {
            match Self::read(&format!("{account_id}#{index}"))? {
                Some(part) => token.push_str(&part),
                None => return Ok(None),
            }
        }
        Ok(Some(token))
    }

    fn save(&self, account_id: &str, refresh_token: &str) -> Result<()> {
        let previous = Self::chunk_count(account_id)?;
        let chunks = split_chunks(refresh_token);
        for (index, chunk) in chunks.iter().enumerate() {
            Self::entry(&format!("{account_id}#{index}"))?
                .set_password(chunk)
                .map_err(credentials_error)?;
        }
        for index in chunks.len()..previous {
            Self::remove(&format!("{account_id}#{index}"))?;
        }
        Self::entry(account_id)?
            .set_password(&chunks.len().to_string())
            .map_err(credentials_error)
    }

    fn delete(&self, account_id: &str) -> Result<()> {
        let count = Self::chunk_count(account_id)?;
        for index in 0..count {
            Self::remove(&format!("{account_id}#{index}"))?;
        }
        Self::remove(account_id)
    }
}

fn credentials_error(error: keyring::Error) -> EngineError {
    EngineError::Credentials(error.to_string())
}

/// Divide em partes de até [`CHUNK_LEN`] caracteres (tokens são ASCII, mas a divisão respeita
/// limites de caractere de qualquer forma).
fn split_chunks(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    chars
        .chunks(CHUNK_LEN)
        .map(|chunk| chunk.iter().collect())
        .collect()
}

/// Cofre em memória, para testes.
#[derive(Debug, Default)]
pub struct MemoryTokenStore {
    tokens: Mutex<HashMap<String, String>>,
}

impl TokenStore for MemoryTokenStore {
    fn load(&self, account_id: &str) -> Result<Option<String>> {
        Ok(self.tokens.lock().expect("lock").get(account_id).cloned())
    }

    fn save(&self, account_id: &str, refresh_token: &str) -> Result<()> {
        self.tokens
            .lock()
            .expect("lock")
            .insert(account_id.to_owned(), refresh_token.to_owned());
        Ok(())
    }

    fn delete(&self, account_id: &str) -> Result<()> {
        self.tokens.lock().expect("lock").remove(account_id);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_long_tokens_and_joins_back() {
        let token = "x".repeat(2500);
        let chunks = split_chunks(&token);
        assert_eq!(
            chunks.iter().map(String::len).collect::<Vec<_>>(),
            [1000, 1000, 500]
        );
        assert_eq!(chunks.concat(), token);
    }

    #[test]
    fn empty_token_has_no_chunks() {
        assert!(split_chunks("").is_empty());
    }
}
