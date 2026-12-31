//! O índice: os itens da pasta-base de cada conta, num SQLite local. É dele que saem a árvore
//! unificada, a busca e o relatório de colisões, sem consultar o OneDrive.
//!
//! Cada item guarda o caminho relativo à pasta-base (`path`) e uma chave sem diferença de
//! maiúsculas (`path_key`, `parent_key`), porque o OneDrive e o Windows não distinguem `Jogos` de
//! `jogos`: pastas com o mesmo caminho em contas diferentes se juntam por essa chave.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use graph::DriveItem;
use rusqlite::{Connection, OptionalExtension, params};
use unicode_normalization::UnicodeNormalization;

use crate::error::{EngineError, Result};

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS sync_state (
    account_id   TEXT PRIMARY KEY,
    base_item_id TEXT,
    scope        TEXT NOT NULL DEFAULT 'folder',
    delta_link   TEXT,
    pending_link TEXT,
    last_sync_at INTEGER,
    -- Fase da conta (`AccountPhase`): só a conta pronta pode ter algo apagado ou alterado por
    -- falta no índice.
    phase        TEXT NOT NULL DEFAULT 'first',
    -- Sobe a cada listagem completa recomeçada; itens que a listagem não trouxe saem no fim.
    generation   INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS items (
    account_id  TEXT NOT NULL,
    id          TEXT NOT NULL,
    parent_id   TEXT,
    name        TEXT NOT NULL,
    name_folded TEXT NOT NULL,
    is_folder   INTEGER NOT NULL,
    size        INTEGER NOT NULL DEFAULT 0,
    modified_at TEXT,
    crc32       TEXT,
    sha1        TEXT,
    quick_xor   TEXT,
    -- Caminho relativo à pasta-base ('' para a própria); NULL fora dela.
    path        TEXT,
    path_key    TEXT,
    parent_key  TEXT,
    -- Geração da conta em que o delta trouxe o item pela última vez.
    seen        INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (account_id, id)
) WITHOUT ROWID;

CREATE INDEX IF NOT EXISTS items_parent ON items (account_id, parent_id);
CREATE INDEX IF NOT EXISTS items_parent_key ON items (parent_key);
CREATE INDEX IF NOT EXISTS items_path_key ON items (path_key);

-- Renomear e apagar feitos no computador, esperando ir para a nuvem (fase 4). Ficam aqui para
-- não se perderem se o app fechar antes.
CREATE TABLE IF NOT EXISTS write_ops (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    kind        TEXT NOT NULL,
    path        TEXT NOT NULL,
    target      TEXT,
    is_folder   INTEGER NOT NULL,
    account_id  TEXT,
    item_id     TEXT,
    state       TEXT NOT NULL DEFAULT 'pending',
    created_at  INTEGER NOT NULL,
    next_try_at INTEGER NOT NULL,
    attempts    INTEGER NOT NULL DEFAULT 0,
    last_error  TEXT
);

-- Sessões de upload em andamento, para continuar o envio depois de reabrir o app.
CREATE TABLE IF NOT EXISTS uploads (
    path_key   TEXT PRIMARY KEY,
    upload_url TEXT NOT NULL,
    size       INTEGER NOT NULL,
    modified   INTEGER,
    account_id TEXT NOT NULL,
    item_id    TEXT,
    parent_id  TEXT,
    name       TEXT
) WITHOUT ROWID;

-- Último download feito pelo app em cada arquivo, para liberar primeiro o usado há mais tempo.
CREATE TABLE IF NOT EXISTS local_use (
    path_key  TEXT PRIMARY KEY,
    last_used INTEGER NOT NULL
) WITHOUT ROWID;

-- Arquivos que o app sabe estarem iguais no computador e na nuvem: como estavam dos dois lados
-- na última vez que o app confirmou. Gravado a cada envio (antes de converter o arquivo) e
-- quando o app confere que nada mudou. Arquivos vindos da nuvem e nunca mexidos não têm linha.
CREATE TABLE IF NOT EXISTS synced (
    path_key    TEXT PRIMARY KEY,
    path        TEXT NOT NULL,
    account_id  TEXT NOT NULL,
    item_id     TEXT NOT NULL,
    size        INTEGER NOT NULL,
    local_mtime INTEGER,
    cloud_mtime INTEGER,
    ctag        TEXT,
    quick_xor   TEXT,
    synced_at   INTEGER NOT NULL
) WITHOUT ROWID;

-- Valores soltos do app (ex.: a última pasta registrada no Windows).
CREATE TABLE IF NOT EXISTS meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
) WITHOUT ROWID;
"#;

/// De onde vem o delta: da pasta-base (o normal) ou do OneDrive inteiro (se a conta não aceitar
/// delta de pasta).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeltaScope {
    Folder,
    Drive,
}

impl DeltaScope {
    fn as_str(self) -> &'static str {
        match self {
            Self::Folder => "folder",
            Self::Drive => "drive",
        }
    }

    fn parse(text: &str) -> Self {
        if text == "drive" {
            Self::Drive
        } else {
            Self::Folder
        }
    }
}

/// Em que pé está o índice de uma conta. Só uma conta pronta tem o índice completo: nas outras,
/// faltar no índice não quer dizer que o item sumiu da nuvem, e nada é apagado, trocado ou
/// enviado por causa disso (A7 em `docs/ANALISE.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AccountPhase {
    /// A primeira listagem ainda não terminou (ou a conta nunca sincronizou).
    First,
    /// Índice completo, atualizado pelo delta.
    Ready,
    /// Listagem completa recomeçada (o OneDrive pediu, ou a pasta-base foi recriada). O índice
    /// continua com os itens de antes até o fim.
    Resync,
    /// A pasta-base não foi encontrada na conta. O índice fica como estava.
    BaseMissing,
}

impl AccountPhase {
    fn as_str(self) -> &'static str {
        match self {
            Self::First => "first",
            Self::Ready => "ready",
            Self::Resync => "resync",
            Self::BaseMissing => "base_missing",
        }
    }

    fn parse(text: &str) -> Self {
        match text {
            "ready" => Self::Ready,
            "resync" => Self::Resync,
            "base_missing" => Self::BaseMissing,
            _ => Self::First,
        }
    }

    /// A listagem da pasta pode mostrar os itens da conta: só a primeira listagem incompleta
    /// fica de fora (nas outras fases, o índice tem a última versão conhecida).
    pub fn listable(self) -> bool {
        self != Self::First
    }
}

/// Onde a sincronização de uma conta parou.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncState {
    pub base_item_id: Option<String>,
    pub scope: DeltaScope,
    pub phase: AccountPhase,
    /// Link para a próxima sincronização incremental.
    pub delta_link: Option<String>,
    /// Página seguinte de uma sincronização interrompida no meio.
    pub pending_link: Option<String>,
    /// Segundos desde 1970 (UTC).
    pub last_sync_at: Option<i64>,
}

/// Um item do índice, já com o caminho.
#[derive(Debug, Clone, PartialEq)]
pub struct IndexedItem {
    pub account_id: String,
    pub id: String,
    pub name: String,
    pub is_folder: bool,
    pub size: u64,
    pub modified_at: Option<String>,
    pub path: String,
    /// Hash do conteúdo informado pelo OneDrive.
    pub quick_xor: Option<String>,
}

/// Números de uma conta no índice.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountCounts {
    pub files: u64,
    pub folders: u64,
    pub size: u64,
    pub with_crc32: u64,
    pub with_sha1: u64,
    pub with_quick_xor: u64,
}

/// Uma operação de escrita guardada (renomear ou apagar).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteOp {
    pub id: i64,
    pub kind: WriteOpKind,
    /// Caminho de antes (relativo à pasta do Acervo).
    pub path: String,
    /// Caminho novo, ao renomear ou mover.
    pub target: Option<String>,
    pub is_folder: bool,
    /// A identidade do arquivo, quando veio do placeholder.
    pub account_id: Option<String>,
    pub item_id: Option<String>,
    /// Exclusão em massa esperando confirmação.
    pub held: bool,
    pub created_at: i64,
    pub next_try_at: i64,
    pub attempts: u32,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteOpKind {
    Rename,
    Delete,
}

impl WriteOpKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Rename => "rename",
            Self::Delete => "delete",
        }
    }
}

/// Uma operação nova, ainda sem ID.
#[derive(Debug, Clone)]
pub struct NewWriteOp<'a> {
    pub kind: WriteOpKind,
    pub path: &'a str,
    pub target: Option<&'a str>,
    pub is_folder: bool,
    pub account_id: Option<&'a str>,
    pub item_id: Option<&'a str>,
    pub at: i64,
}

/// Uma sessão de upload guardada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedUpload {
    pub upload_url: String,
    pub size: u64,
    pub modified: Option<i64>,
    pub account_id: String,
    /// Troca de conteúdo de um arquivo que já existe.
    pub item_id: Option<String>,
    /// Arquivo novo: pasta e nome.
    pub parent_id: Option<String>,
    pub name: Option<String>,
}

/// O que [`Index::check_synced`] encontrou de errado. Tudo vazio: o registro está em ordem.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SyncedCheck {
    /// Os caminhos de cada item registrado em mais de um lugar.
    pub duplicated: Vec<Vec<String>>,
    /// (caminho no registro, caminho do item no índice).
    pub misplaced: Vec<(String, String)>,
    /// Cópias "(conflito PC)" na nuvem.
    pub conflicts: Vec<String>,
}

/// Um arquivo igual nos dois lados, como estava na última confirmação.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncedFile {
    pub path: String,
    pub account_id: String,
    pub item_id: String,
    pub size: u64,
    /// Data do arquivo no computador.
    pub local_mtime: Option<i64>,
    /// Data do item na nuvem (a mesma do blob do placeholder).
    pub cloud_mtime: Option<i64>,
    /// Versão do conteúdo na nuvem.
    pub ctag: Option<String>,
    pub quick_xor: Option<String>,
}

pub struct Index {
    conn: Mutex<Connection>,
}

impl Index {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| EngineError::Index(error.to_string()))?;
        }
        Self::init(Connection::open(path).map_err(index_error)?)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory().map_err(index_error)?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(index_error)?;
        conn.pragma_update(None, "synchronous", "NORMAL")
            .map_err(index_error)?;
        conn.execute_batch(SCHEMA).map_err(index_error)?;
        migrate(&conn).map_err(index_error)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn with<T>(&self, f: impl FnOnce(&mut Connection) -> rusqlite::Result<T>) -> Result<T> {
        let mut conn = self.conn.lock().expect("lock do índice");
        f(&mut conn).map_err(index_error)
    }

    // ---- Estado da sincronização ----

    pub fn sync_state(&self, account_id: &str) -> Result<Option<SyncState>> {
        self.with(|conn| {
            conn.query_row(
                "SELECT base_item_id, scope, delta_link, pending_link, last_sync_at, phase
                 FROM sync_state WHERE account_id = ?1",
                [account_id],
                |row| {
                    Ok(SyncState {
                        base_item_id: row.get(0)?,
                        scope: DeltaScope::parse(&row.get::<_, String>(1)?),
                        delta_link: row.get(2)?,
                        pending_link: row.get(3)?,
                        last_sync_at: row.get(4)?,
                        phase: AccountPhase::parse(&row.get::<_, String>(5)?),
                    })
                },
            )
            .optional()
        })
    }

    /// A fase de cada conta que já passou pela sincronização. Conta sem linha está na
    /// [`AccountPhase::First`].
    pub fn phases(&self) -> Result<HashMap<String, AccountPhase>> {
        self.with(|conn| {
            let mut statement = conn.prepare("SELECT account_id, phase FROM sync_state")?;
            let rows = statement.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    AccountPhase::parse(&row.get::<_, String>(1)?),
                ))
            })?;
            rows.collect()
        })
    }

    pub fn phase(&self, account_id: &str) -> Result<AccountPhase> {
        Ok(self
            .sync_state(account_id)?
            .map_or(AccountPhase::First, |state| state.phase))
    }

    /// Recomeça a listagem completa da conta, com a pasta-base e o escopo dados. Os itens que
    /// já estão no índice ficam até o fim da listagem ([`Self::save_completed`]): só então sai o
    /// que ela não trouxe. Devolve a fase: [`AccountPhase::Resync`] se a conta já tinha itens,
    /// senão [`AccountPhase::First`].
    pub fn restart_account(
        &self,
        account_id: &str,
        base_item_id: &str,
        scope: DeltaScope,
    ) -> Result<AccountPhase> {
        self.with(|conn| {
            let tx = conn.transaction()?;
            let has_items: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM items WHERE account_id = ?1)",
                [account_id],
                |row| row.get(0),
            )?;
            let phase = if has_items {
                AccountPhase::Resync
            } else {
                AccountPhase::First
            };
            tx.execute(
                "INSERT INTO sync_state (account_id, base_item_id, scope, delta_link, pending_link,
                                         phase, generation)
                 VALUES (?1, ?2, ?3, NULL, NULL, ?4, 1)
                 ON CONFLICT (account_id) DO UPDATE SET base_item_id = ?2, scope = ?3,
                   delta_link = NULL, pending_link = NULL, phase = ?4,
                   generation = generation + 1",
                params![account_id, base_item_id, scope.as_str(), phase.as_str()],
            )?;
            tx.commit()?;
            Ok(phase)
        })
    }

    /// Muda só a fase (pasta-base sumida, ou encontrada de novo).
    pub fn set_phase(&self, account_id: &str, phase: AccountPhase) -> Result<()> {
        self.with(|conn| {
            conn.execute(
                "INSERT INTO sync_state (account_id, phase) VALUES (?1, ?2)
                 ON CONFLICT (account_id) DO UPDATE SET phase = ?2",
                params![account_id, phase.as_str()],
            )
            .map(drop)
        })
    }

    /// Guarda a página seguinte, para continuar daí se o app fechar no meio.
    pub fn save_pending(&self, account_id: &str, next_link: &str) -> Result<()> {
        self.with(|conn| {
            conn.execute(
                "UPDATE sync_state SET pending_link = ?2 WHERE account_id = ?1",
                params![account_id, next_link],
            )
            .map(drop)
        })
    }

    /// O delta chegou ao fim: guarda o link da próxima vez e a conta fica pronta. Se a listagem
    /// completa tinha sido recomeçada, os itens que ela não trouxe saem agora (foram apagados na
    /// nuvem enquanto o índice estava velho). Devolve quantos saíram.
    pub fn save_completed(&self, account_id: &str, delta_link: &str, at: i64) -> Result<usize> {
        self.with(|conn| {
            let tx = conn.transaction()?;
            let swept = tx.execute(
                "DELETE FROM items WHERE account_id = ?1 AND seen <
                   (SELECT generation FROM sync_state WHERE account_id = ?1)",
                [account_id],
            )?;
            tx.execute(
                "UPDATE sync_state SET delta_link = ?2, pending_link = NULL, last_sync_at = ?3,
                   phase = 'ready'
                 WHERE account_id = ?1",
                params![account_id, delta_link, at],
            )?;
            tx.commit()?;
            Ok(swept)
        })
    }

    /// Tira a conta do índice (ao desconectar).
    pub fn remove_account(&self, account_id: &str) -> Result<()> {
        self.with(|conn| {
            let tx = conn.transaction()?;
            tx.execute("DELETE FROM items WHERE account_id = ?1", [account_id])?;
            tx.execute("DELETE FROM sync_state WHERE account_id = ?1", [account_id])?;
            tx.commit()
        })
    }

    // ---- Aplicar mudanças ----

    /// Aplica uma página do delta: grava os itens novos ou alterados e apaga os removidos (com
    /// tudo o que havia dentro, se for pasta). Devolve quantos itens mudaram.
    pub fn apply(&self, account_id: &str, items: &[DriveItem]) -> Result<usize> {
        self.with(|conn| {
            let tx = conn.transaction()?;
            let generation: i64 = tx
                .query_row(
                    "SELECT generation FROM sync_state WHERE account_id = ?1",
                    [account_id],
                    |row| row.get(0),
                )
                .optional()?
                .unwrap_or(0);
            {
                let mut upsert = tx.prepare_cached(
                    "INSERT INTO items (account_id, id, parent_id, name, name_folded, is_folder, size,
                                        modified_at, crc32, sha1, quick_xor, seen)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                     ON CONFLICT (account_id, id) DO UPDATE SET
                       parent_id = ?3, name = ?4, name_folded = ?5, is_folder = ?6, size = ?7,
                       modified_at = ?8, crc32 = ?9, sha1 = ?10, quick_xor = ?11, seen = ?12",
                )?;
                let mut delete = tx.prepare_cached(
                    "WITH RECURSIVE subtree(id) AS (
                       SELECT ?2
                       UNION ALL
                       SELECT items.id FROM items JOIN subtree ON items.parent_id = subtree.id
                       WHERE items.account_id = ?1
                     )
                     DELETE FROM items WHERE account_id = ?1 AND id IN (SELECT id FROM subtree)",
                )?;
                for item in items {
                    if item.is_deleted() {
                        delete.execute(params![account_id, item.id])?;
                        continue;
                    }
                    let hashes = item.hashes();
                    upsert.execute(params![
                        account_id,
                        item.id,
                        item.parent_id(),
                        item.name,
                        fold(&item.name),
                        item.is_folder(),
                        item.size as i64,
                        item.last_modified_date_time,
                        hashes.and_then(|hashes| hashes.crc32_hash.as_deref()),
                        hashes.and_then(|hashes| hashes.sha1_hash.as_deref()),
                        hashes.and_then(|hashes| hashes.quick_xor_hash.as_deref()),
                        generation,
                    ])?;
                }
            }
            tx.commit()?;
            Ok(items.len())
        })
    }

    /// Recalcula o caminho de todos os itens da conta a partir da pasta-base. Necessário depois
    /// de aplicar mudanças: um pai pode chegar depois dos filhos, e renomear uma pasta muda o
    /// caminho de tudo dentro dela. Só grava as linhas que mudaram.
    pub fn rebuild_paths(&self, account_id: &str, base_item_id: &str) -> Result<()> {
        self.with(|conn| {
            struct Row {
                id: String,
                parent_id: Option<String>,
                name: String,
                path: Option<String>,
            }
            let rows: Vec<Row> = {
                let mut statement = conn
                    .prepare("SELECT id, parent_id, name, path FROM items WHERE account_id = ?1")?;
                statement
                    .query_map([account_id], |row| {
                        Ok(Row {
                            id: row.get(0)?,
                            parent_id: row.get(1)?,
                            name: row.get(2)?,
                            path: row.get(3)?,
                        })
                    })?
                    .collect::<rusqlite::Result<_>>()?
            };

            let mut children: HashMap<&str, Vec<usize>> = HashMap::new();
            for (index, row) in rows.iter().enumerate() {
                if let Some(parent) = row.parent_id.as_deref() {
                    children.entry(parent).or_default().push(index);
                }
            }

            // Busca em largura a partir da pasta-base.
            let mut computed: HashMap<usize, String> = HashMap::with_capacity(rows.len());
            let mut queue: Vec<(&str, String)> = vec![(base_item_id, String::new())];
            if let Some(base) = rows.iter().position(|row| row.id == base_item_id) {
                computed.insert(base, String::new());
            }
            while let Some((id, path)) = queue.pop() {
                for &child in children.get(id).map(Vec::as_slice).unwrap_or_default() {
                    let row = &rows[child];
                    let child_path = join(&path, &row.name);
                    computed.insert(child, child_path.clone());
                    queue.push((row.id.as_str(), child_path));
                }
            }

            let tx = conn.transaction()?;
            {
                let mut update = tx.prepare_cached(
                    "UPDATE items SET path = ?3, path_key = ?4, parent_key = ?5
                     WHERE account_id = ?1 AND id = ?2",
                )?;
                for (index, row) in rows.iter().enumerate() {
                    let path = computed.get(&index);
                    if path == row.path.as_ref() {
                        continue;
                    }
                    let (path_key, parent_key) = match path {
                        Some(path) if !path.is_empty() => {
                            (Some(key(path)), Some(key(parent_of(path))))
                        }
                        Some(_) => (Some(String::new()), None),
                        None => (None, None),
                    };
                    update.execute(params![account_id, row.id, path, path_key, parent_key])?;
                }
            }
            tx.commit()
        })
    }

    // ---- Consultas ----

    /// Itens de todas as contas cuja pasta-pai é `parent` (relativo à pasta-base).
    pub fn children(&self, parent: &str) -> Result<Vec<IndexedItem>> {
        self.with(|conn| {
            let mut statement = conn.prepare_cached(&format!(
                "SELECT {ITEM_COLUMNS} FROM items WHERE parent_key = ?1 ORDER BY is_folder DESC, name_folded"
            ))?;
            statement
                .query_map([key(parent)], indexed_item)?
                .collect()
        })
    }

    /// Existe pasta com esse caminho em alguma conta (`""` = a raiz do acervo, sempre existe).
    pub fn folder_exists(&self, path: &str) -> Result<bool> {
        if path.is_empty() {
            return Ok(true);
        }
        self.with(|conn| {
            conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM items WHERE path_key = ?1 AND is_folder = 1)",
                [key(path)],
                |row| row.get(0),
            )
        })
    }

    /// Busca por nome no acervo inteiro. Cada palavra precisa aparecer no nome, sem diferença de
    /// maiúsculas nem de acentos (`pokemon` acha `Pokémon`).
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<IndexedItem>> {
        let words: Vec<String> = fold(query)
            .split_whitespace()
            .map(|word| format!("%{}%", escape_like(word)))
            .collect();
        if words.is_empty() {
            return Ok(Vec::new());
        }
        let conditions = (0..words.len())
            .map(|index| format!("name_folded LIKE ?{} ESCAPE '\\'", index + 1))
            .collect::<Vec<_>>()
            .join(" AND ");
        let sql = format!(
            "SELECT {ITEM_COLUMNS} FROM items
             WHERE path IS NOT NULL AND path <> '' AND {conditions}
             ORDER BY is_folder DESC, length(name), name_folded
             LIMIT {limit}"
        );
        self.with(|conn| {
            let mut statement = conn.prepare(&sql)?;
            statement
                .query_map(rusqlite::params_from_iter(words.iter()), indexed_item)?
                .collect()
        })
    }

    /// Caminhos que existem em mais de uma conta e não são só pastas (pastas iguais se juntam;
    /// arquivos iguais, ou arquivo contra pasta, não). Agrupados por caminho.
    pub fn collisions(&self) -> Result<Vec<Vec<IndexedItem>>> {
        self.with(|conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {ITEM_COLUMNS}, path_key FROM items WHERE path_key IN (
                   SELECT path_key FROM items
                   WHERE path IS NOT NULL AND path <> ''
                   GROUP BY path_key
                   HAVING COUNT(DISTINCT account_id) > 1 AND SUM(is_folder = 0) > 0
                 )
                 ORDER BY path_key, account_id"
            ))?;
            let rows = statement
                .query_map([], |row| Ok((indexed_item(row)?, row.get::<_, String>(8)?)))?;
            let mut groups: Vec<Vec<IndexedItem>> = Vec::new();
            let mut last_key: Option<String> = None;
            for row in rows {
                let (item, path_key) = row?;
                if last_key.as_deref() != Some(path_key.as_str()) {
                    groups.push(Vec::new());
                    last_key = Some(path_key);
                }
                groups.last_mut().expect("grupo aberto").push(item);
            }
            Ok(groups)
        })
    }

    /// Contagens por conta (só itens dentro da pasta-base).
    pub fn counts(&self) -> Result<HashMap<String, AccountCounts>> {
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT account_id,
                        SUM(is_folder = 0), SUM(is_folder = 1 AND path <> ''),
                        COALESCE(SUM(CASE WHEN is_folder = 0 THEN size END), 0),
                        SUM(crc32 IS NOT NULL), SUM(sha1 IS NOT NULL), SUM(quick_xor IS NOT NULL)
                 FROM items WHERE path IS NOT NULL GROUP BY account_id",
            )?;
            let rows = statement.query_map([], |row| {
                let number = |index: usize| -> rusqlite::Result<u64> {
                    Ok(row.get::<_, Option<i64>>(index)?.unwrap_or(0).max(0) as u64)
                };
                Ok((
                    row.get::<_, String>(0)?,
                    AccountCounts {
                        files: number(1)?,
                        folders: number(2)?,
                        size: number(3)?,
                        with_crc32: number(4)?,
                        with_sha1: number(5)?,
                        with_quick_xor: number(6)?,
                    },
                ))
            })?;
            rows.collect()
        })
    }

    // ---- Escrita (fase 4) ----

    /// A pasta-base de uma conta.
    pub fn base_item_id(&self, account_id: &str) -> Result<Option<String>> {
        Ok(self
            .sync_state(account_id)?
            .and_then(|state| state.base_item_id))
    }

    /// ID da pasta com esse caminho nesta conta (`""` = a pasta-base).
    pub fn folder_id(&self, account_id: &str, path: &str) -> Result<Option<String>> {
        if path.is_empty() {
            return self.base_item_id(account_id);
        }
        self.with(|conn| {
            conn.query_row(
                "SELECT id FROM items WHERE account_id = ?1 AND path_key = ?2 AND is_folder = 1",
                params![account_id, key(path)],
                |row| row.get(0),
            )
            .optional()
        })
    }

    /// Os itens com esse caminho, em todas as contas.
    pub fn items_at(&self, path: &str) -> Result<Vec<IndexedItem>> {
        self.with(|conn| {
            let mut statement = conn.prepare_cached(&format!(
                "SELECT {ITEM_COLUMNS} FROM items WHERE path_key = ?1 ORDER BY account_id"
            ))?;
            statement.query_map([key(path)], indexed_item)?.collect()
        })
    }

    /// Um item pelo ID.
    /// Só itens dentro do Acervo: fora da pasta-base (delta do OneDrive inteiro, ou item movido
    /// para fora pelo site) o item não tem caminho e conta como desconhecido.
    pub fn item(&self, account_id: &str, id: &str) -> Result<Option<IndexedItem>> {
        self.with(|conn| {
            conn.query_row(
                &format!(
                    "SELECT {ITEM_COLUMNS} FROM items
                     WHERE account_id = ?1 AND id = ?2 AND path IS NOT NULL"
                ),
                params![account_id, id],
                indexed_item,
            )
            .optional()
        })
    }

    /// Arquivos e bytes de um item e tudo dentro dele.
    pub fn subtree_size(&self, account_id: &str, id: &str) -> Result<(u64, u64)> {
        self.with(|conn| {
            conn.query_row(
                "WITH RECURSIVE subtree(id) AS (
                   SELECT ?2
                   UNION ALL
                   SELECT items.id FROM items JOIN subtree ON items.parent_id = subtree.id
                   WHERE items.account_id = ?1
                 )
                 SELECT COALESCE(SUM(is_folder = 0), 0), COALESCE(SUM(CASE WHEN is_folder = 0 THEN size END), 0)
                 FROM items WHERE account_id = ?1 AND id IN (SELECT id FROM subtree)",
                params![account_id, id],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?.max(0) as u64,
                        row.get::<_, i64>(1)?.max(0) as u64,
                    ))
                },
            )
        })
    }

    /// Grava um item que o próprio app criou ou mudou na nuvem, já com o caminho, sem esperar o
    /// delta (que depois traz o mesmo item e não muda nada).
    pub fn place(&self, account_id: &str, item: &DriveItem, path: &str) -> Result<()> {
        self.apply(account_id, std::slice::from_ref(item))?;
        self.with(|conn| {
            conn.execute(
                "UPDATE items SET path = ?3, path_key = ?4, parent_key = ?5
                 WHERE account_id = ?1 AND id = ?2",
                params![account_id, item.id, path, key(path), key(parent_of(path))],
            )
            .map(drop)
        })
    }

    /// Tira do índice um item apagado pelo app (e tudo dentro dele).
    pub fn forget_item(&self, account_id: &str, id: &str) -> Result<()> {
        let deleted: DriveItem = serde_json::from_value(serde_json::json!({
            "id": id, "name": "", "deleted": {}
        }))
        .expect("item apagado válido");
        self.apply(account_id, &[deleted]).map(drop)
    }

    /// Recalcula os caminhos de uma conta (depois de renomear ou mover uma pasta).
    pub fn rebuild_account_paths(&self, account_id: &str) -> Result<()> {
        match self.base_item_id(account_id)? {
            Some(base) => self.rebuild_paths(account_id, &base),
            None => Ok(()),
        }
    }

    pub fn push_op(&self, op: &NewWriteOp<'_>) -> Result<i64> {
        self.with(|conn| {
            conn.execute(
                "INSERT INTO write_ops (kind, path, target, is_folder, account_id, item_id,
                                        created_at, next_try_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
                params![
                    op.kind.as_str(),
                    op.path,
                    op.target,
                    op.is_folder,
                    op.account_id,
                    op.item_id,
                    op.at
                ],
            )?;
            Ok(conn.last_insert_rowid())
        })
    }

    /// Todas as operações guardadas, na ordem em que chegaram.
    pub fn ops(&self) -> Result<Vec<WriteOp>> {
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT id, kind, path, target, is_folder, account_id, item_id, state, created_at,
                        next_try_at, attempts, last_error
                 FROM write_ops ORDER BY id",
            )?;
            statement
                .query_map([], |row| {
                    Ok(WriteOp {
                        id: row.get(0)?,
                        kind: if row.get::<_, String>(1)? == "rename" {
                            WriteOpKind::Rename
                        } else {
                            WriteOpKind::Delete
                        },
                        path: row.get(2)?,
                        target: row.get(3)?,
                        is_folder: row.get(4)?,
                        account_id: row.get(5)?,
                        item_id: row.get(6)?,
                        held: row.get::<_, String>(7)? == "held",
                        created_at: row.get(8)?,
                        next_try_at: row.get(9)?,
                        attempts: row.get::<_, i64>(10)?.max(0) as u32,
                        last_error: row.get(11)?,
                    })
                })?
                .collect()
        })
    }

    pub fn finish_op(&self, id: i64) -> Result<()> {
        self.with(|conn| {
            conn.execute("DELETE FROM write_ops WHERE id = ?1", [id])
                .map(drop)
        })
    }

    /// Marca uma falha e quando tentar de novo.
    pub fn retry_op(&self, id: i64, error: &str, next_try_at: i64) -> Result<()> {
        self.with(|conn| {
            conn.execute(
                "UPDATE write_ops SET attempts = attempts + 1, last_error = ?2, next_try_at = ?3
                 WHERE id = ?1",
                params![id, error, next_try_at],
            )
            .map(drop)
        })
    }

    /// Adia sem contar como falha (a conta do item ainda não está pronta).
    pub fn postpone_op(&self, id: i64, reason: &str, next_try_at: i64) -> Result<()> {
        self.with(|conn| {
            conn.execute(
                "UPDATE write_ops SET last_error = ?2, next_try_at = ?3 WHERE id = ?1",
                params![id, reason, next_try_at],
            )
            .map(drop)
        })
    }

    /// Segura (`true`) ou libera (`false`) exclusões em massa.
    pub fn hold_ops(&self, ids: &[i64], held: bool) -> Result<()> {
        self.with(|conn| {
            let tx = conn.transaction()?;
            {
                let mut update =
                    tx.prepare_cached("UPDATE write_ops SET state = ?2 WHERE id = ?1")?;
                for id in ids {
                    update.execute(params![id, if held { "held" } else { "confirmed" }])?;
                }
            }
            tx.commit()
        })
    }

    /// Exclusões que a pessoa já confirmou (não passam de novo pela trava).
    pub fn confirmed_ops(&self) -> Result<Vec<i64>> {
        self.with(|conn| {
            let mut statement =
                conn.prepare("SELECT id FROM write_ops WHERE state = 'confirmed'")?;
            statement.query_map([], |row| row.get(0))?.collect()
        })
    }

    pub fn save_upload(&self, path: &str, upload: &SavedUpload) -> Result<()> {
        self.with(|conn| {
            conn.execute(
                "INSERT OR REPLACE INTO uploads (path_key, upload_url, size, modified, account_id,
                                                 item_id, parent_id, name)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    key(path),
                    upload.upload_url,
                    upload.size as i64,
                    upload.modified,
                    upload.account_id,
                    upload.item_id,
                    upload.parent_id,
                    upload.name
                ],
            )
            .map(drop)
        })
    }

    pub fn saved_upload(&self, path: &str) -> Result<Option<SavedUpload>> {
        self.with(|conn| {
            conn.query_row(
                "SELECT upload_url, size, modified, account_id, item_id, parent_id, name
                 FROM uploads WHERE path_key = ?1",
                [key(path)],
                |row| {
                    Ok(SavedUpload {
                        upload_url: row.get(0)?,
                        size: row.get::<_, i64>(1)?.max(0) as u64,
                        modified: row.get(2)?,
                        account_id: row.get(3)?,
                        item_id: row.get(4)?,
                        parent_id: row.get(5)?,
                        name: row.get(6)?,
                    })
                },
            )
            .optional()
        })
    }

    pub fn forget_upload(&self, path: &str) -> Result<()> {
        self.with(|conn| {
            conn.execute("DELETE FROM uploads WHERE path_key = ?1", [key(path)])
                .map(drop)
        })
    }

    // ---- Estado sincronizado ----

    pub fn record_synced(&self, file: &SyncedFile, at: i64) -> Result<()> {
        self.with(|conn| {
            conn.execute(
                "INSERT OR REPLACE INTO synced (path_key, path, account_id, item_id, size,
                                                local_mtime, cloud_mtime, ctag, quick_xor, synced_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    key(&file.path),
                    file.path,
                    file.account_id,
                    file.item_id,
                    file.size as i64,
                    file.local_mtime,
                    file.cloud_mtime,
                    file.ctag,
                    file.quick_xor,
                    at
                ],
            )
            .map(drop)
        })
    }

    /// Um placeholder vindo da nuvem foi baixado: grava a linha, a não ser que já exista uma do
    /// mesmo item e da mesma versão (que pode ser mais completa, de um envio).
    pub fn note_downloaded(&self, file: &SyncedFile, at: i64) -> Result<()> {
        self.with(|conn| {
            conn.execute(
                "INSERT INTO synced (path_key, path, account_id, item_id, size,
                                     local_mtime, cloud_mtime, ctag, quick_xor, synced_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                 ON CONFLICT (path_key) DO UPDATE SET
                     path = excluded.path, account_id = excluded.account_id,
                     item_id = excluded.item_id, size = excluded.size,
                     local_mtime = excluded.local_mtime, cloud_mtime = excluded.cloud_mtime,
                     ctag = excluded.ctag, quick_xor = excluded.quick_xor,
                     synced_at = excluded.synced_at
                 WHERE synced.account_id <> excluded.account_id
                    OR synced.item_id <> excluded.item_id
                    OR synced.cloud_mtime IS NOT excluded.cloud_mtime",
                params![
                    key(&file.path),
                    file.path,
                    file.account_id,
                    file.item_id,
                    file.size as i64,
                    file.local_mtime,
                    file.cloud_mtime,
                    file.ctag,
                    file.quick_xor,
                    at
                ],
            )
            .map(drop)
        })
    }

    pub fn synced(&self, path: &str) -> Result<Option<SyncedFile>> {
        self.with(|conn| {
            conn.query_row(
                "SELECT path, account_id, item_id, size, local_mtime, cloud_mtime, ctag, quick_xor
                 FROM synced WHERE path_key = ?1",
                [key(path)],
                synced_row,
            )
            .optional()
        })
    }

    /// Um renomear ou mover chegou à nuvem: as linhas de `from` (e de dentro dela, se for pasta)
    /// passam para `to`. Se o destino já tem a linha do mesmo item, ela fica e a do caminho antigo
    /// sai: um placeholder lido no caminho novo antes de o renomear chegar à nuvem já gravou a
    /// linha dele lá (bug de 30/12: o renomear batia na chave e repetia para sempre). Linha de
    /// outro item no destino sobrou de um arquivo que não está mais ali e é trocada.
    pub fn move_synced(&self, from: &str, to: &str) -> Result<()> {
        let depth = from.split('/').count();
        self.with(|conn| {
            let tx = conn.transaction()?;
            let rows = synced_under(&tx, from)?;
            for row in rows {
                let rest: Vec<&str> = row.path.split('/').skip(depth).collect();
                let path = if rest.is_empty() {
                    to.to_owned()
                } else {
                    format!("{to}/{}", rest.join("/"))
                };
                if key(&path) != key(&row.path) {
                    let there: Option<(String, String)> = tx
                        .query_row(
                            "SELECT account_id, item_id FROM synced WHERE path_key = ?1",
                            [key(&path)],
                            |found| Ok((found.get(0)?, found.get(1)?)),
                        )
                        .optional()?;
                    match there {
                        Some((account, item))
                            if account == row.account_id && item == row.item_id =>
                        {
                            tx.execute("DELETE FROM synced WHERE path_key = ?1", [key(&row.path)])?;
                            continue;
                        }
                        // De outro item: sobrou de um arquivo que não está mais ali.
                        Some(_) => {
                            tx.execute("DELETE FROM synced WHERE path_key = ?1", [key(&path)])?;
                        }
                        None => {}
                    }
                }
                tx.execute(
                    "UPDATE synced SET path_key = ?1, path = ?2 WHERE path_key = ?3",
                    params![key(&path), path, key(&row.path)],
                )?;
            }
            tx.commit()
        })
    }

    /// Apagado (o arquivo, ou tudo dentro da pasta).
    pub fn forget_synced(&self, path: &str) -> Result<()> {
        self.with(|conn| {
            let tx = conn.transaction()?;
            for row in synced_under(&tx, path)? {
                tx.execute("DELETE FROM synced WHERE path_key = ?1", [key(&row.path)])?;
            }
            tx.commit()
        })
    }

    /// Tira as linhas de itens que o índice não conhece mais (apagados na nuvem ou fora do
    /// acervo). Devolve quantas saíram.
    pub fn prune_synced(&self) -> Result<usize> {
        self.with(|conn| {
            conn.execute(
                "DELETE FROM synced WHERE NOT EXISTS (
                     SELECT 1 FROM items
                     WHERE items.account_id = synced.account_id AND items.id = synced.item_id
                       AND items.path IS NOT NULL)",
                [],
            )
        })
    }

    /// Diagnóstico do registro (`acervo-cli verificar`): itens registrados em mais de um caminho,
    /// linhas cujo caminho não é o do item no índice e cópias de conflito na nuvem.
    pub fn check_synced(&self) -> Result<SyncedCheck> {
        self.with(|conn| {
            let mut duplicated = Vec::new();
            let mut statement = conn.prepare(
                "SELECT group_concat(path, char(10)) FROM synced
                 GROUP BY account_id, item_id HAVING count(*) > 1",
            )?;
            for paths in statement.query_map([], |row| row.get::<_, String>(0))? {
                duplicated.push(paths?.lines().map(str::to_owned).collect());
            }
            let mut misplaced = Vec::new();
            let mut statement = conn.prepare(
                "SELECT synced.path, items.path FROM synced
                 JOIN items ON items.account_id = synced.account_id AND items.id = synced.item_id
                 WHERE items.path IS NOT NULL AND items.path_key <> synced.path_key",
            )?;
            for pair in statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))? {
                misplaced.push(pair?);
            }
            let mut conflicts = Vec::new();
            let mut statement = conn.prepare(
                "SELECT path FROM items WHERE path IS NOT NULL AND name LIKE '%(conflito PC)%'
                 ORDER BY path_key",
            )?;
            for path in statement.query_map([], |row| row.get(0))? {
                conflicts.push(path?);
            }
            Ok(SyncedCheck {
                duplicated,
                misplaced,
                conflicts,
            })
        })
    }

    // ---- Uso dos arquivos no computador (limite do cache) ----

    /// O app baixou algo de `path` em `at` (segundos desde 1970).
    pub fn touch(&self, path: &str, at: i64) -> Result<()> {
        self.with(|conn| {
            conn.execute(
                "INSERT INTO local_use (path_key, last_used) VALUES (?1, ?2)
                 ON CONFLICT (path_key) DO UPDATE SET last_used = MAX(last_used, excluded.last_used)",
                params![key(path), at],
            )
            .map(drop)
        })
    }

    /// Um valor solto do app.
    pub fn meta(&self, name: &str) -> Result<Option<String>> {
        self.with(|conn| {
            conn.query_row("SELECT value FROM meta WHERE key = ?1", [name], |row| {
                row.get(0)
            })
            .optional()
        })
    }

    pub fn set_meta(&self, name: &str, value: &str) -> Result<()> {
        self.with(|conn| {
            conn.execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2)
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                [name, value],
            )
            .map(drop)
        })
    }

    /// Último download de cada caminho, pela chave de [`key`].
    pub fn last_downloads(&self) -> Result<HashMap<String, i64>> {
        self.with(|conn| {
            let mut statement = conn.prepare("SELECT path_key, last_used FROM local_use")?;
            let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            rows.collect()
        })
    }
}

const ITEM_COLUMNS: &str = "account_id, id, name, is_folder, size, modified_at, path, quick_xor";

fn indexed_item(row: &rusqlite::Row<'_>) -> rusqlite::Result<IndexedItem> {
    Ok(IndexedItem {
        account_id: row.get(0)?,
        id: row.get(1)?,
        name: row.get(2)?,
        is_folder: row.get(3)?,
        size: row.get::<_, i64>(4)?.max(0) as u64,
        modified_at: row.get(5)?,
        path: row.get(6)?,
        quick_xor: row.get(7)?,
    })
}

/// Colunas que chegaram depois da primeira versão do índice. `CREATE TABLE IF NOT EXISTS` não
/// mexe em tabelas que já existem, então os índices antigos ganham as colunas aqui.
fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    if add_column(conn, "sync_state", "phase", "TEXT NOT NULL DEFAULT 'first'")? {
        // Contas que já tinham terminado uma listagem estão prontas.
        conn.execute(
            "UPDATE sync_state SET phase = 'ready' WHERE last_sync_at IS NOT NULL",
            [],
        )?;
    }
    add_column(
        conn,
        "sync_state",
        "generation",
        "INTEGER NOT NULL DEFAULT 0",
    )?;
    add_column(conn, "items", "seen", "INTEGER NOT NULL DEFAULT 0")?;
    Ok(())
}

/// Acrescenta a coluna se ela não existe. Devolve se acrescentou.
fn add_column(
    conn: &Connection,
    table: &str,
    column: &str,
    definition: &str,
) -> rusqlite::Result<bool> {
    let exists: bool = conn.query_row(
        &format!("SELECT EXISTS (SELECT 1 FROM pragma_table_info('{table}') WHERE name = ?1)"),
        [column],
        |row| row.get(0),
    )?;
    if !exists {
        conn.execute_batch(&format!(
            "ALTER TABLE {table} ADD COLUMN {column} {definition}"
        ))?;
    }
    Ok(!exists)
}

fn index_error(error: rusqlite::Error) -> EngineError {
    EngineError::Index(error.to_string())
}

fn join(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_owned()
    } else {
        format!("{parent}/{name}")
    }
}

fn synced_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SyncedFile> {
    Ok(SyncedFile {
        path: row.get(0)?,
        account_id: row.get(1)?,
        item_id: row.get(2)?,
        size: row.get::<_, i64>(3)?.max(0) as u64,
        local_mtime: row.get(4)?,
        cloud_mtime: row.get(5)?,
        ctag: row.get(6)?,
        quick_xor: row.get(7)?,
    })
}

/// As linhas de `path` e de dentro dele.
fn synced_under(conn: &Connection, path: &str) -> rusqlite::Result<Vec<SyncedFile>> {
    let path_key = key(path);
    let mut statement = conn.prepare(
        "SELECT path, account_id, item_id, size, local_mtime, cloud_mtime, ctag, quick_xor
         FROM synced WHERE path_key = ?1 OR substr(path_key, 1, length(?1) + 1) = ?1 || '/'",
    )?;
    let rows = statement.query_map([path_key], synced_row)?;
    rows.collect()
}

fn parent_of(path: &str) -> &str {
    path.rfind('/').map_or("", |index| &path[..index])
}

/// Chave sem diferença de maiúsculas, como o OneDrive e o Windows comparam nomes.
pub fn key(path: &str) -> String {
    path.to_lowercase()
}

/// Para a busca: minúsculas e sem acentos.
pub fn fold(text: &str) -> String {
    text.nfd()
        .filter(|character| !unicode_normalization::char::is_combining_mark(*character))
        .collect::<String>()
        .to_lowercase()
}

fn escape_like(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, parent: &str, name: &str, folder: bool) -> DriveItem {
        let mut value = serde_json::json!({
            "id": id, "name": name, "size": 10, "parentReference": { "id": parent }
        });
        if folder {
            value["folder"] = serde_json::json!({ "childCount": 0 });
        } else {
            value["file"] = serde_json::json!({ "hashes": { "quickXorHash": "q" } });
        }
        serde_json::from_value(value).unwrap()
    }

    fn deleted(id: &str) -> DriveItem {
        serde_json::from_value(serde_json::json!({ "id": id, "name": "", "deleted": {} })).unwrap()
    }

    fn base(id: &str) -> DriveItem {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": "Acervo", "folder": {}, "parentReference": { "id": "root" }
        }))
        .unwrap()
    }

    fn names(items: &[IndexedItem]) -> Vec<(&str, &str)> {
        items
            .iter()
            .map(|item| (item.account_id.as_str(), item.path.as_str()))
            .collect()
    }

    fn sample() -> Index {
        let index = Index::open_in_memory().unwrap();
        index
            .restart_account("A", "a0", DeltaScope::Folder)
            .unwrap();
        index
            .restart_account("B", "b0", DeltaScope::Folder)
            .unwrap();
        // Filho antes do pai, como o delta pode entregar.
        index
            .apply(
                "A",
                &[
                    item("a3", "a2", "Zelda (USA).7z", false),
                    base("a0"),
                    item("a1", "a0", "jogos", true),
                    item("a2", "a1", "snes", true),
                    item("a4", "a0", "filmes", true),
                ],
            )
            .unwrap();
        index
            .apply(
                "B",
                &[
                    base("b0"),
                    item("b1", "b0", "Jogos", true),
                    item("b2", "b1", "SNES", true),
                    item("b3", "b2", "Pokémon Red (USA).7z", false),
                    item("b4", "b2", "zelda (usa).7z", false),
                ],
            )
            .unwrap();
        index.rebuild_paths("A", "a0").unwrap();
        index.rebuild_paths("B", "b0").unwrap();
        index
    }

    #[test]
    fn computes_paths_even_when_children_arrive_first() {
        let index = sample();
        let children = index.children("jogos/snes").unwrap();
        assert_eq!(
            names(&children),
            [
                ("B", "Jogos/SNES/Pokémon Red (USA).7z"),
                ("A", "jogos/snes/Zelda (USA).7z"),
                ("B", "Jogos/SNES/zelda (usa).7z"),
            ]
        );
    }

    #[test]
    fn folders_with_different_case_merge_in_the_same_parent() {
        let index = sample();
        let root = index.children("").unwrap();
        assert_eq!(
            names(&root),
            [("A", "filmes"), ("A", "jogos"), ("B", "Jogos")]
        );
        assert!(index.folder_exists("JOGOS/snes").unwrap());
        assert!(!index.folder_exists("jogos/nes").unwrap());
    }

    #[test]
    fn renaming_a_folder_moves_everything_inside() {
        let index = sample();
        index
            .apply("A", &[item("a1", "a0", "games", true)])
            .unwrap();
        index.rebuild_paths("A", "a0").unwrap();

        assert_eq!(
            names(&index.children("games/snes").unwrap()),
            [("A", "games/snes/Zelda (USA).7z")]
        );
    }

    #[test]
    fn deleting_a_folder_removes_its_contents() {
        let index = sample();
        index.apply("A", &[deleted("a1")]).unwrap();
        index.rebuild_paths("A", "a0").unwrap();

        assert_eq!(index.counts().unwrap()["A"].files, 0);
        assert_eq!(
            names(&index.children("").unwrap()),
            [("A", "filmes"), ("B", "Jogos")]
        );
    }

    #[test]
    fn search_ignores_case_and_accents() {
        let index = sample();
        assert_eq!(
            names(&index.search("pokemon RED", 10).unwrap()),
            [("B", "Jogos/SNES/Pokémon Red (USA).7z")]
        );
        assert_eq!(index.search("snes", 10).unwrap().len(), 2);
        assert!(index.search("100%", 10).unwrap().is_empty());
        assert!(index.search("   ", 10).unwrap().is_empty());
    }

    #[test]
    fn reports_files_with_the_same_path_in_two_accounts() {
        let index = sample();
        let collisions = index.collisions().unwrap();
        assert_eq!(collisions.len(), 1);
        assert_eq!(
            names(&collisions[0]),
            [
                ("A", "jogos/snes/Zelda (USA).7z"),
                ("B", "Jogos/SNES/zelda (usa).7z")
            ]
        );
    }

    #[test]
    fn counts_files_folders_and_hashes() {
        let index = sample();
        let counts = index.counts().unwrap();
        assert_eq!(
            counts["B"],
            AccountCounts {
                files: 2,
                folders: 2,
                size: 20,
                with_crc32: 0,
                with_sha1: 0,
                with_quick_xor: 2
            }
        );
    }

    #[test]
    fn items_outside_the_base_folder_are_ignored() {
        let index = Index::open_in_memory().unwrap();
        index.restart_account("A", "a0", DeltaScope::Drive).unwrap();
        index
            .apply(
                "A",
                &[
                    base("a0"),
                    item("x1", "root", "Josiane", true),
                    item("a1", "a0", "jogos", true),
                ],
            )
            .unwrap();
        index.rebuild_paths("A", "a0").unwrap();

        assert_eq!(names(&index.children("").unwrap()), [("A", "jogos")]);
        assert!(index.search("josiane", 10).unwrap().is_empty());
    }

    #[test]
    fn sync_state_round_trip_and_reset() {
        let index = sample();
        index.save_pending("A", "next").unwrap();
        index.save_completed("A", "delta", 1_700_000_000).unwrap();

        let state = index.sync_state("A").unwrap().unwrap();
        assert_eq!(state.delta_link.as_deref(), Some("delta"));
        assert_eq!(state.pending_link, None);
        assert_eq!(state.last_sync_at, Some(1_700_000_000));

        assert_eq!(state.phase, AccountPhase::Ready);

        // Recomeçar não esvazia a conta: os itens ficam até a listagem nova terminar (A7).
        let phase = index
            .restart_account("A", "novo", DeltaScope::Drive)
            .unwrap();
        assert_eq!(phase, AccountPhase::Resync);
        let state = index.sync_state("A").unwrap().unwrap();
        assert_eq!(state.base_item_id.as_deref(), Some("novo"));
        assert_eq!(state.scope, DeltaScope::Drive);
        assert_eq!(state.delta_link, None);
        assert_eq!(state.phase, AccountPhase::Resync);
        assert!(index.counts().unwrap().contains_key("A"));
    }

    #[test]
    fn resync_keeps_items_until_the_listing_ends_then_drops_the_unseen() {
        let index = sample();
        index.save_completed("A", "d1", 1).unwrap();
        index
            .restart_account("A", "a0", DeltaScope::Folder)
            .unwrap();

        // A listagem nova traz tudo menos o filme; no meio dela, o índice ainda tem o filme.
        index
            .apply(
                "A",
                &[
                    base("a0"),
                    item("a1", "a0", "jogos", true),
                    item("a2", "a1", "snes", true),
                    item("a3", "a2", "Zelda (USA).7z", false),
                ],
            )
            .unwrap();
        assert_eq!(index.items_at("filmes").unwrap().len(), 1);
        assert_eq!(index.phase("A").unwrap(), AccountPhase::Resync);

        let swept = index.save_completed("A", "d2", 2).unwrap();

        assert_eq!(swept, 1);
        assert!(index.items_at("filmes").unwrap().is_empty());
        // O da conta A continua (e o da B, com o mesmo nome, nem foi tocado).
        assert_eq!(
            index.items_at("jogos/snes/Zelda (USA).7z").unwrap().len(),
            2
        );
        assert_eq!(index.phase("A").unwrap(), AccountPhase::Ready);
        // Delta incremental: nada sai por não ter vindo.
        assert_eq!(index.save_completed("A", "d3", 3).unwrap(), 0);
        assert_eq!(index.items_at("jogos").unwrap().len(), 2);
    }

    #[test]
    fn phases_start_as_first_and_base_missing_keeps_items() {
        let index = sample();
        assert_eq!(index.phase("A").unwrap(), AccountPhase::First);
        assert_eq!(index.phase("Z").unwrap(), AccountPhase::First);
        index.save_completed("A", "d1", 1).unwrap();

        index.set_phase("A", AccountPhase::BaseMissing).unwrap();

        assert_eq!(index.phase("A").unwrap(), AccountPhase::BaseMissing);
        assert!(index.counts().unwrap().contains_key("A"));
        let phases = index.phases().unwrap();
        assert_eq!(phases.get("B"), Some(&AccountPhase::First));
    }

    #[test]
    fn old_index_gets_the_new_columns() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("velho.sqlite3");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE sync_state (account_id TEXT PRIMARY KEY, base_item_id TEXT,
                   scope TEXT NOT NULL DEFAULT 'folder', delta_link TEXT, pending_link TEXT,
                   last_sync_at INTEGER);
                 INSERT INTO sync_state (account_id, base_item_id, last_sync_at) VALUES ('A', 'a0', 5);
                 INSERT INTO sync_state (account_id, base_item_id) VALUES ('B', 'b0');
                 CREATE TABLE items (account_id TEXT NOT NULL, id TEXT NOT NULL, parent_id TEXT,
                   name TEXT NOT NULL, name_folded TEXT NOT NULL, is_folder INTEGER NOT NULL,
                   size INTEGER NOT NULL DEFAULT 0, modified_at TEXT, crc32 TEXT, sha1 TEXT,
                   quick_xor TEXT, path TEXT, path_key TEXT, parent_key TEXT,
                   PRIMARY KEY (account_id, id)) WITHOUT ROWID;
                 INSERT INTO items (account_id, id, name, name_folded, is_folder)
                   VALUES ('A', 'x', 'x', 'x', 0);",
            )
            .unwrap();
        }

        let index = Index::open(&path).unwrap();

        assert_eq!(index.phase("A").unwrap(), AccountPhase::Ready);
        assert_eq!(index.phase("B").unwrap(), AccountPhase::First);
        // A geração começa em 0 e o item também: um delta incremental não o tira.
        assert_eq!(index.save_completed("A", "d", 6).unwrap(), 0);
    }

    #[test]
    fn rebuilding_200k_items_is_fast_enough() {
        let index = Index::open_in_memory().unwrap();
        index
            .restart_account("A", "a0", DeltaScope::Folder)
            .unwrap();
        let mut items = vec![base("a0")];
        for folder in 0..200 {
            items.push(item(
                &format!("d{folder}"),
                "a0",
                &format!("pasta {folder}"),
                true,
            ));
            for file in 0..1000 {
                items.push(item(
                    &format!("f{folder}-{file}"),
                    &format!("d{folder}"),
                    &format!("jogo {file}.7z"),
                    false,
                ));
            }
        }
        let started = std::time::Instant::now();
        for page in items.chunks(200) {
            index.apply("A", page).unwrap();
        }
        index.rebuild_paths("A", "a0").unwrap();
        let elapsed = started.elapsed();

        assert_eq!(index.counts().unwrap()["A"].files, 200_000);
        assert_eq!(index.children("pasta 7").unwrap().len(), 1000);
        // Folga grande para máquinas de CI lentas e build de debug.
        assert!(elapsed.as_secs() < 60, "{elapsed:?}");
    }

    #[test]
    fn finds_folders_per_account_and_places_new_items() {
        let index = sample();
        assert_eq!(index.folder_id("A", "").unwrap().as_deref(), Some("a0"));
        assert_eq!(
            index.folder_id("B", "JOGOS/snes").unwrap().as_deref(),
            Some("b2")
        );
        assert_eq!(index.folder_id("A", "filmes/x").unwrap(), None);

        index
            .place(
                "A",
                &item("a9", "a2", "Zelda.srm", false),
                "jogos/snes/Zelda.srm",
            )
            .unwrap();
        let found = index.items_at("Jogos/SNES/zelda.srm").unwrap();
        assert_eq!(names(&found), [("A", "jogos/snes/Zelda.srm")]);
        assert_eq!(index.subtree_size("B", "b1").unwrap(), (2, 20));

        index.forget_item("B", "b1").unwrap();
        assert!(
            index
                .items_at("Jogos")
                .unwrap()
                .iter()
                .all(|item| item.account_id == "A")
        );
    }

    #[test]
    fn keeps_write_ops_and_uploads() {
        let index = Index::open_in_memory().unwrap();
        let id = index
            .push_op(&NewWriteOp {
                kind: WriteOpKind::Delete,
                path: "jogos/a.srm",
                target: None,
                is_folder: false,
                account_id: Some("A"),
                item_id: Some("a1"),
                at: 100,
            })
            .unwrap();
        index.retry_op(id, "sem conexão", 160).unwrap();
        index.hold_ops(&[id], true).unwrap();
        let ops = index.ops().unwrap();
        assert_eq!(ops.len(), 1);
        assert!(ops[0].held);
        assert_eq!((ops[0].attempts, ops[0].next_try_at), (1, 160));
        index.hold_ops(&[id], false).unwrap();
        assert_eq!(index.confirmed_ops().unwrap(), [id]);
        index.finish_op(id).unwrap();
        assert!(index.ops().unwrap().is_empty());

        let upload = SavedUpload {
            upload_url: "https://up/1".into(),
            size: 10,
            modified: Some(5),
            account_id: "A".into(),
            item_id: None,
            parent_id: Some("a0".into()),
            name: Some("x.bin".into()),
        };
        index.save_upload("Filmes/X.bin", &upload).unwrap();
        assert_eq!(index.saved_upload("filmes/x.bin").unwrap(), Some(upload));
        index.forget_upload("filmes/x.bin").unwrap();
        assert_eq!(index.saved_upload("filmes/x.bin").unwrap(), None);
    }

    #[test]
    fn meta_keeps_the_last_value() {
        let index = Index::open_in_memory().unwrap();
        assert_eq!(index.meta("mount_path").unwrap(), None);
        index.set_meta("mount_path", "C:\\A").unwrap();
        index.set_meta("mount_path", "C:\\B").unwrap();
        assert_eq!(index.meta("mount_path").unwrap().as_deref(), Some("C:\\B"));
    }

    #[test]
    fn items_outside_the_base_folder_are_unknown() {
        let index = Index::open_in_memory().unwrap();
        index
            .restart_account("A", "base", DeltaScope::Drive)
            .unwrap();
        index
            .apply(
                "A",
                &[
                    base("base"),
                    item("f1", "base", "dentro.zip", false),
                    item("f2", "outra", "fora.zip", false),
                ],
            )
            .unwrap();
        index.rebuild_paths("A", "base").unwrap();

        assert_eq!(index.item("A", "f1").unwrap().unwrap().path, "dentro.zip");
        assert!(index.item("A", "f2").unwrap().is_none());
    }

    fn synced_file(path: &str, item_id: &str) -> SyncedFile {
        SyncedFile {
            path: path.to_owned(),
            account_id: "A".into(),
            item_id: item_id.into(),
            size: 10,
            local_mtime: Some(1),
            cloud_mtime: Some(2),
            ctag: Some("c".into()),
            quick_xor: Some("q".into()),
        }
    }

    #[test]
    fn synced_rows_follow_renames_and_deletes() {
        let index = Index::open_in_memory().unwrap();
        for (path, id) in [
            ("Jogos/snes/a.srm", "1"),
            ("Jogos/snes/sub/b.srm", "2"),
            ("Jogos/snes2/c.srm", "3"),
        ] {
            index.record_synced(&synced_file(path, id), 0).unwrap();
        }
        assert_eq!(
            index.synced("jogos/SNES/A.srm").unwrap().unwrap().item_id,
            "1"
        );

        // Pasta renomeada: o que está dentro vai junto; a vizinha de nome parecido fica.
        index
            .move_synced("Jogos/SNES", "Jogos/Super Nintendo")
            .unwrap();
        assert!(index.synced("Jogos/snes/a.srm").unwrap().is_none());
        let moved = index
            .synced("Jogos/super nintendo/sub/b.srm")
            .unwrap()
            .unwrap();
        assert_eq!(moved.path, "Jogos/Super Nintendo/sub/b.srm");
        assert!(index.synced("Jogos/snes2/c.srm").unwrap().is_some());

        // Arquivo renomeado.
        index
            .move_synced("Jogos/snes2/c.srm", "Jogos/snes2/d.srm")
            .unwrap();
        assert_eq!(
            index.synced("Jogos/snes2/d.srm").unwrap().unwrap().item_id,
            "3"
        );

        index.forget_synced("Jogos/Super Nintendo").unwrap();
        assert!(
            index
                .synced("Jogos/Super Nintendo/a.srm")
                .unwrap()
                .is_none()
        );
        assert!(index.synced("Jogos/snes2/d.srm").unwrap().is_some());
    }

    #[test]
    fn move_onto_an_existing_row_finishes() {
        let index = Index::open_in_memory().unwrap();
        // Lido no caminho novo antes de o renomear chegar à nuvem: o download gravou a linha.
        index
            .record_synced(&synced_file("S/a.mkv", "1"), 0)
            .unwrap();
        let downloaded = SyncedFile {
            ctag: None,
            ..synced_file("S/Season 01/a.mkv", "1")
        };
        index.note_downloaded(&downloaded, 1).unwrap();
        index.move_synced("S/a.mkv", "S/Season 01/a.mkv").unwrap();
        assert!(index.synced("S/a.mkv").unwrap().is_none());
        assert_eq!(
            index.synced("S/Season 01/a.mkv").unwrap().unwrap(),
            downloaded
        );
        // Repetir (a operação tentada de novo) não falha.
        index.move_synced("S/a.mkv", "S/Season 01/a.mkv").unwrap();

        // Linha de outro item no destino: sobrou, e a do item movido fica no lugar.
        index
            .record_synced(&synced_file("S/b.mkv", "2"), 0)
            .unwrap();
        index
            .record_synced(&synced_file("S/c.mkv", "3"), 0)
            .unwrap();
        index.move_synced("S/b.mkv", "S/c.mkv").unwrap();
        assert_eq!(index.synced("S/c.mkv").unwrap().unwrap().item_id, "2");
        assert!(index.synced("S/b.mkv").unwrap().is_none());

        // Só maiúsculas: a linha continua.
        index.move_synced("S/c.mkv", "S/C.mkv").unwrap();
        assert_eq!(index.synced("S/C.mkv").unwrap().unwrap().path, "S/C.mkv");
    }

    #[test]
    fn downloads_do_not_overwrite_a_current_row() {
        let index = Index::open_in_memory().unwrap();
        let uploaded = SyncedFile {
            ctag: Some("c".into()),
            ..synced_file("a.srm", "1")
        };
        index.record_synced(&uploaded, 0).unwrap();
        // Mesma versão: a linha do envio (com cTag) fica.
        let downloaded = SyncedFile {
            ctag: None,
            local_mtime: Some(2),
            ..synced_file("a.srm", "1")
        };
        index.note_downloaded(&downloaded, 1).unwrap();
        assert_eq!(index.synced("a.srm").unwrap().unwrap(), uploaded);
        // Outra versão (a passada da nuvem trocou o placeholder): a linha acompanha.
        let newer = SyncedFile {
            cloud_mtime: Some(9),
            ..downloaded.clone()
        };
        index.note_downloaded(&newer, 2).unwrap();
        assert_eq!(index.synced("a.srm").unwrap().unwrap(), newer);
        index
            .note_downloaded(&synced_file("b.srm", "2"), 3)
            .unwrap();
        assert!(index.synced("b.srm").unwrap().is_some());
    }

    #[test]
    fn synced_rows_of_unknown_items_are_pruned() {
        let index = Index::open_in_memory().unwrap();
        index
            .restart_account("A", "base", DeltaScope::Folder)
            .unwrap();
        index
            .apply("A", &[base("base"), item("f1", "base", "a.zip", false)])
            .unwrap();
        index.rebuild_paths("A", "base").unwrap();
        index.record_synced(&synced_file("a.zip", "f1"), 0).unwrap();
        index
            .record_synced(&synced_file("b.zip", "sumiu"), 0)
            .unwrap();

        assert_eq!(index.prune_synced().unwrap(), 1);
        assert!(index.synced("a.zip").unwrap().is_some());
        assert!(index.synced("b.zip").unwrap().is_none());
    }

    #[test]
    fn check_finds_duplicates_and_stale_paths() {
        let index = Index::open_in_memory().unwrap();
        index
            .restart_account("A", "base", DeltaScope::Folder)
            .unwrap();
        index
            .apply(
                "A",
                &[
                    base("base"),
                    item("f1", "base", "a.mkv", false),
                    item("f2", "base", "b (conflito PC).mkv", false),
                ],
            )
            .unwrap();
        index.rebuild_paths("A", "base").unwrap();
        assert_eq!(
            index.check_synced().unwrap().conflicts,
            ["b (conflito PC).mkv"]
        );

        index.record_synced(&synced_file("a.mkv", "f1"), 0).unwrap();
        assert!(index.check_synced().unwrap().duplicated.is_empty());
        index
            .record_synced(&synced_file("velho/a.mkv", "f1"), 0)
            .unwrap();
        let check = index.check_synced().unwrap();
        assert_eq!(check.duplicated.len(), 1);
        assert_eq!(check.duplicated[0].len(), 2);
        assert_eq!(
            check.misplaced,
            [("velho/a.mkv".to_owned(), "a.mkv".to_owned())]
        );
    }
}
