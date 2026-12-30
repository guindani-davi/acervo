//! Leitura do acervo unificado a partir do índice: listar uma pasta, buscar, colisões e números.

use std::sync::Arc;

use crate::config::ConfigStore;
use crate::dto::{
    AccountOverview, AccountRef, Collision, CollisionItem, CollisionReport, LibraryEntry,
    LibraryListing, LibraryOverview, SearchResults,
};
use crate::error::{EngineError, Result};
use crate::index::{Index, IndexedItem, key};

/// Máximo de resultados de uma busca.
pub const SEARCH_LIMIT: usize = 200;

pub struct Library {
    index: Arc<Index>,
    config: Arc<ConfigStore>,
}

impl Library {
    pub fn new(index: Arc<Index>, config: Arc<ConfigStore>) -> Self {
        Self { index, config }
    }

    /// Conteúdo de uma pasta do acervo (`""` = raiz), juntando todas as contas.
    pub fn list(&self, path: &str) -> Result<LibraryListing> {
        let path = normalize(path);
        if !self.index.folder_exists(&path)? {
            return Err(EngineError::PathNotFound(path));
        }
        let rows = self.known(self.index.children(&path)?);
        Ok(LibraryListing {
            path,
            entries: merge(rows),
            accounts: self.account_refs(),
        })
    }

    pub fn search(&self, query: &str) -> Result<SearchResults> {
        let rows = self.known(self.index.search(query, SEARCH_LIMIT + 1)?);
        let truncated = rows.len() > SEARCH_LIMIT;
        let mut entries = merge(rows);
        entries.truncate(SEARCH_LIMIT);
        Ok(SearchResults {
            query: query.trim().to_owned(),
            entries,
            truncated,
            accounts: self.account_refs(),
        })
    }

    pub fn collisions(&self) -> Result<CollisionReport> {
        let known = self.known_ids();
        let collisions = self
            .index
            .collisions()?
            .into_iter()
            .map(|group| {
                group
                    .into_iter()
                    .filter(|item| known.contains(&item.account_id))
                    .collect::<Vec<_>>()
            })
            .filter(|group| group.len() > 1)
            .map(|group| Collision {
                path: group[0].path.clone(),
                items: group
                    .into_iter()
                    .map(|item| CollisionItem {
                        account_id: item.account_id,
                        path: item.path,
                        is_folder: item.is_folder,
                        size: item.size,
                        modified_at: item.modified_at,
                    })
                    .collect(),
            })
            .collect();
        Ok(CollisionReport {
            collisions,
            accounts: self.account_refs(),
        })
    }

    pub fn overview(&self) -> Result<LibraryOverview> {
        let counts = self.index.counts()?;
        let accounts: Vec<AccountOverview> = self
            .config
            .get()
            .accounts
            .into_iter()
            .map(|record| {
                let count = counts.get(&record.id).cloned().unwrap_or_default();
                AccountOverview {
                    account_id: record.id,
                    email: record.email,
                    files: count.files,
                    folders: count.folders,
                    size: count.size,
                    with_crc32: count.with_crc32,
                    with_sha1: count.with_sha1,
                    with_quick_xor: count.with_quick_xor,
                }
            })
            .collect();
        Ok(LibraryOverview {
            files: accounts.iter().map(|account| account.files).sum(),
            folders: accounts.iter().map(|account| account.folders).sum(),
            size: accounts.iter().map(|account| account.size).sum(),
            collisions: self.collisions()?.collisions.len() as u64,
            accounts,
        })
    }

    fn account_refs(&self) -> Vec<AccountRef> {
        self.config
            .get()
            .accounts
            .into_iter()
            .map(|record| AccountRef {
                id: record.id,
                email: record.email,
            })
            .collect()
    }

    fn known_ids(&self) -> Vec<String> {
        self.config
            .get()
            .accounts
            .into_iter()
            .map(|record| record.id)
            .collect()
    }

    /// Descarta itens de contas que já foram desconectadas (o índice pode demorar a limpar).
    fn known(&self, rows: Vec<IndexedItem>) -> Vec<IndexedItem> {
        let known = self.known_ids();
        rows.into_iter()
            .filter(|row| known.contains(&row.account_id))
            .collect()
    }
}

/// Junta as pastas com o mesmo caminho (sem diferença de maiúsculas). Arquivos não se juntam:
/// se o mesmo caminho aparece mais de uma vez com algum arquivo, cada um vira uma entrada
/// marcada como colisão. Mantém a ordem de chegada.
fn merge(rows: Vec<IndexedItem>) -> Vec<LibraryEntry> {
    let mut groups: Vec<(String, Vec<IndexedItem>)> = Vec::new();
    for row in rows {
        let path_key = key(&row.path);
        match groups
            .iter_mut()
            .find(|(existing, _)| *existing == path_key)
        {
            Some((_, group)) => group.push(row),
            None => groups.push((path_key, vec![row])),
        }
    }

    let mut entries = Vec::new();
    for (_, group) in groups {
        if group.iter().all(|row| row.is_folder) {
            let first = &group[0];
            let mut accounts: Vec<String> = Vec::new();
            for row in &group {
                if !accounts.contains(&row.account_id) {
                    accounts.push(row.account_id.clone());
                }
            }
            entries.push(LibraryEntry {
                name: first.name.clone(),
                path: first.path.clone(),
                is_folder: true,
                size: group.iter().map(|row| row.size).sum(),
                modified_at: group.iter().filter_map(|row| row.modified_at.clone()).max(),
                accounts,
                collision: false,
                local: None,
            });
        } else {
            let collision = group.len() > 1;
            entries.extend(group.into_iter().map(|row| LibraryEntry {
                name: row.name,
                path: row.path,
                is_folder: row.is_folder,
                size: row.size,
                modified_at: row.modified_at,
                accounts: vec![row.account_id],
                collision,
                local: None,
            }));
        }
    }
    entries
}

/// `"/jogos//snes/"` → `"jogos/snes"`.
fn normalize(path: &str) -> String {
    path.split(['/', '\\'])
        .filter(|segment| !segment.is_empty() && *segment != "." && *segment != "..")
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AccountRecord, ConfigFile};
    use crate::index::DeltaScope;
    use graph::DriveItem;

    fn item(id: &str, parent: &str, name: &str, folder: bool, size: u64) -> DriveItem {
        let mut value = serde_json::json!({
            "id": id, "name": name, "size": size, "parentReference": { "id": parent },
            "lastModifiedDateTime": format!("2026-12-0{}T10:00:00Z", size % 9 + 1)
        });
        value[if folder { "folder" } else { "file" }] = serde_json::json!({});
        serde_json::from_value(value).unwrap()
    }

    fn library() -> (Library, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let config =
            Arc::new(ConfigStore::load(ConfigFile::new(dir.path().join("c.toml"))).unwrap());
        config
            .update(|config| {
                for (id, email) in [("A", "a@x"), ("B", "b@x")] {
                    config.accounts.push(AccountRecord {
                        id: id.into(),
                        email: email.into(),
                        display_name: None,
                        base_folder: "Acervo".into(),
                    });
                }
                Ok(())
            })
            .unwrap();
        let index = Arc::new(Index::open_in_memory().unwrap());
        for (account, base) in [("A", "a0"), ("B", "b0"), ("C", "c0")] {
            index
                .restart_account(account, base, DeltaScope::Folder)
                .unwrap();
        }
        index
            .apply(
                "A",
                &[
                    item("a1", "a0", "jogos", true, 300),
                    item("a2", "a1", "snes", true, 300),
                    item("a3", "a2", "Zelda.7z", false, 300),
                ],
            )
            .unwrap();
        index
            .apply(
                "B",
                &[
                    item("b1", "b0", "Jogos", true, 50),
                    item("b2", "b1", "gba", true, 20),
                    item("b5", "b1", "snes", true, 30),
                    item("b3", "b5", "zelda.7z", false, 30),
                    item("b4", "b0", "filmes", true, 7),
                ],
            )
            .unwrap();
        // Conta já desconectada, ainda no índice.
        index
            .apply("C", &[item("c1", "c0", "jogos", true, 1)])
            .unwrap();
        for (account, base) in [("A", "a0"), ("B", "b0"), ("C", "c0")] {
            index.rebuild_paths(account, base).unwrap();
        }
        (Library::new(index, config), dir)
    }

    #[test]
    fn root_merges_folders_from_all_accounts() {
        let (library, _dir) = library();
        let listing = library.list("").unwrap();

        let entries: Vec<_> = listing
            .entries
            .iter()
            .map(|entry| (entry.name.as_str(), entry.size, entry.accounts.join(",")))
            .collect();
        assert_eq!(
            entries,
            [("filmes", 7, "B".into()), ("jogos", 350, "A,B".into())]
        );
        assert_eq!(listing.accounts.len(), 2);
    }

    #[test]
    fn same_file_in_two_accounts_is_flagged() {
        let (library, _dir) = library();
        let listing = library.list("JOGOS/snes/").unwrap();

        assert_eq!(listing.path, "JOGOS/snes");
        assert_eq!(listing.entries.len(), 2);
        assert!(listing.entries.iter().all(|entry| entry.collision));
        assert_eq!(library.collisions().unwrap().collisions.len(), 1);
    }

    #[test]
    fn unknown_folder_is_an_error() {
        let (library, _dir) = library();
        assert_eq!(library.list("nada").unwrap_err().code(), "path_not_found");
    }

    #[test]
    fn search_merges_folders_and_skips_removed_accounts() {
        let (library, _dir) = library();
        let results = library.search("snes").unwrap();

        assert_eq!(results.entries.len(), 1);
        assert_eq!(results.entries[0].accounts, ["A", "B"]);
        assert!(!results.truncated);
        assert!(library.search("jogos").unwrap().entries[0].accounts.len() == 2);
    }

    #[test]
    fn overview_sums_files_per_account() {
        let (library, _dir) = library();
        let overview = library.overview().unwrap();

        assert_eq!(overview.files, 2);
        assert_eq!(overview.folders, 6);
        assert_eq!(overview.size, 330);
        assert_eq!(overview.collisions, 1);
        assert_eq!(overview.accounts[1].email, "b@x");
    }
}
