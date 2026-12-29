//! Leituras do próprio app que não podem baixar nada: conferir o hash de um placeholder que o
//! Windows diz estar inteiro no disco. Enquanto a leitura está aberta, pedidos de dados do
//! próprio processo para esse caminho falham na hora em vez de baixar (ver `windows::fetch_data`).
//! O Windows às vezes diz que o arquivo está inteiro quando não está (`CLAUDE.md`), e ler um
//! jogo de 25 GB para conferir um renomear baixaria tudo.

use std::collections::HashMap;
use std::io::{self, Read};
use std::sync::Mutex;

static BLOCKED: Mutex<Option<HashMap<String, usize>>> = Mutex::new(None);

fn key(path: &str) -> String {
    path.to_lowercase()
}

/// O caminho (relativo à pasta do Acervo) está sendo lido sem poder baixar.
pub fn blocked(path: &str) -> bool {
    BLOCKED
        .lock()
        .expect("lock")
        .as_ref()
        .is_some_and(|paths| paths.contains_key(&key(path)))
}

fn block(path: &str) {
    *BLOCKED
        .lock()
        .expect("lock")
        .get_or_insert_with(HashMap::new)
        .entry(key(path))
        .or_default() += 1;
}

fn unblock(path: &str) {
    let mut guard = BLOCKED.lock().expect("lock");
    let Some(paths) = guard.as_mut() else {
        return;
    };
    let path = key(path);
    if let Some(count) = paths.get_mut(&path) {
        *count -= 1;
        if *count == 0 {
            paths.remove(&path);
        }
    }
}

/// Um arquivo aberto para ler só o que já está no disco. Ler um trecho que falta dá erro.
pub struct LocalOnlyFile {
    file: std::fs::File,
    path: String,
}

impl LocalOnlyFile {
    /// Bloqueia downloads de `path` (relativo) e abre `full` com o `open` dado.
    pub(crate) fn open(
        path: &str,
        open: impl FnOnce() -> Result<std::fs::File, crate::MountError>,
    ) -> Result<Self, crate::MountError> {
        block(path);
        match open() {
            Ok(file) => Ok(Self {
                file,
                path: path.to_owned(),
            }),
            Err(error) => {
                unblock(path);
                Err(error)
            }
        }
    }
}

impl Read for LocalOnlyFile {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.file.read(buffer)
    }
}

impl Drop for LocalOnlyFile {
    fn drop(&mut self) {
        unblock(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_only_while_open_and_ignores_case() {
        let dir = tempfile::tempdir().unwrap();
        let full = dir.path().join("a.srm");
        std::fs::write(&full, b"abc").unwrap();
        assert!(!blocked("Jogos/A.srm"));
        let mut file =
            LocalOnlyFile::open("Jogos/A.srm", || Ok(std::fs::File::open(&full).unwrap())).unwrap();
        let second =
            LocalOnlyFile::open("jogos/a.srm", || Ok(std::fs::File::open(&full).unwrap())).unwrap();
        assert!(blocked("jogos/a.SRM"));
        let mut content = String::new();
        file.read_to_string(&mut content).unwrap();
        assert_eq!(content, "abc");
        drop(file);
        assert!(blocked("Jogos/A.srm"), "a segunda leitura continua aberta");
        drop(second);
        assert!(!blocked("Jogos/A.srm"));
    }
}
