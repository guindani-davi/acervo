//! O que já está no disco, dentro da pasta do Acervo: aplicar nos placeholders o que mudou na
//! nuvem e escolher o que liberar quando o cache passa do limite.
//!
//! As regras são funções sobre o trait [`LocalFs`], para os testes rodarem sem o Windows. Regra
//! que vale para tudo aqui: arquivo que não é placeholder (criado por algum programa, como o
//! `.srm` do RetroArch ou um `.nsp` descomprimido) nunca é apagado nem sobrescrito.

use std::collections::HashMap;

use mount::{BackendError, Entry, LocalItem, MountError, Pin};

use crate::index::key;
use crate::plan::{self, AccountGate, Reconcile, TreeChild};

/// O disco, visto pelas regras desta parte.
pub trait LocalFs: Send + Sync {
    fn scan(&self, dir: &str) -> Result<Vec<LocalItem>, MountError>;
    fn remove(&self, path: &str) -> Result<(), MountError>;
    fn replace(&self, path: &str, entry: &Entry) -> Result<(), MountError>;
    fn dehydrate(&self, path: &str) -> Result<u64, MountError>;
}

impl LocalFs for mount::MountHandle {
    fn scan(&self, dir: &str) -> Result<Vec<LocalItem>, MountError> {
        mount::MountHandle::scan(self, dir)
    }
    fn remove(&self, path: &str) -> Result<(), MountError> {
        mount::MountHandle::remove(self, path)
    }
    fn replace(&self, path: &str, entry: &Entry) -> Result<(), MountError> {
        mount::MountHandle::replace(self, path, entry)
    }
    fn dehydrate(&self, path: &str) -> Result<u64, MountError> {
        mount::MountHandle::dehydrate(self, path)
    }
}

/// Só leitura, sem a pasta conectada (CLI): serve para medir o cache.
pub struct OfflineFs {
    pub root: std::path::PathBuf,
}

impl LocalFs for OfflineFs {
    fn scan(&self, dir: &str) -> Result<Vec<LocalItem>, MountError> {
        let path = dir
            .split('/')
            .filter(|part| !part.is_empty())
            .fold(self.root.clone(), |path, part| path.join(part));
        mount::scan_path(&path)
    }
    fn remove(&self, _path: &str) -> Result<(), MountError> {
        Err(MountError::Unsupported)
    }
    fn replace(&self, _path: &str, _entry: &Entry) -> Result<(), MountError> {
        Err(MountError::Unsupported)
    }
    fn dehydrate(&self, _path: &str) -> Result<u64, MountError> {
        Err(MountError::Unsupported)
    }
}

/// O que a pasta deveria ter, segundo o índice (o mesmo que o Windows recebe ao abrir a pasta).
pub type Expected<'a> = dyn Fn(&str) -> Result<Vec<Entry>, BackendError> + 'a;

/// O que uma passada de [`reconcile`] fez.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ReconcileReport {
    pub removed: Vec<String>,
    pub replaced: Vec<String>,
    /// Arquivos comuns que impediram uma pasta apagada na nuvem de sair do disco.
    pub kept: Vec<String>,
    /// Itens em uso ou com erro: ficam para a próxima passada.
    pub skipped: Vec<String>,
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_owned()
    } else {
        format!("{dir}/{name}")
    }
}

/// Aplica nos placeholders que já existem no disco o que mudou na nuvem: some o que foi apagado,
/// renomeado ou movido (o nome novo aparece quando a pasta for aberta de novo) e o que mudou de
/// conteúdo é atualizado e liberado. Itens novos não são criados aqui: o Windows pede quando a
/// pasta é aberta.
pub fn reconcile(
    fs: &dyn LocalFs,
    expected: &Expected<'_>,
) -> Result<ReconcileReport, BackendError> {
    reconcile_keeping(fs, expected, &|_| false, &AccountGate::default())
}

/// Como [`reconcile`], sem tocar no que `keep` protege (o destino de um renomear feito no
/// computador que ainda não chegou à nuvem: o índice não o conhece, e ele seria apagado) nem no
/// que é de conta que não está pronta (`gate`, A7: o índice dela pode estar incompleto).
pub fn reconcile_keeping(
    fs: &dyn LocalFs,
    expected: &Expected<'_>,
    keep: &dyn Fn(&str) -> bool,
    gate: &AccountGate,
) -> Result<ReconcileReport, BackendError> {
    let mut report = ReconcileReport::default();
    let walk = Walk {
        fs,
        expected,
        keep,
        gate,
    };
    walk.dir("", &mut report)?;
    Ok(report)
}

/// O que uma passada de [`reconcile_keeping`] consulta.
struct Walk<'a> {
    fs: &'a dyn LocalFs,
    expected: &'a Expected<'a>,
    keep: &'a dyn Fn(&str) -> bool,
    gate: &'a AccountGate,
}

impl Walk<'_> {
    fn dir(&self, dir: &str, report: &mut ReconcileReport) -> Result<(), BackendError> {
        let Self {
            fs,
            expected,
            keep,
            gate,
        } = *self;
        let Ok(local) = fs.scan(dir) else {
            report.skipped.push(dir.to_owned());
            return Ok(());
        };
        if local.is_empty() {
            return Ok(());
        }
        let wanted: HashMap<String, Entry> = expected(dir)?
            .into_iter()
            .map(|entry| (key(&entry.name), entry))
            .collect();

        for item in local {
            let path = join(dir, &item.name);
            let target = wanted.get(&key(&item.name));
            match plan::reconcile_item(&item, target, keep(&path), gate.settled(&item)) {
                Reconcile::Leave => {}
                Reconcile::Recurse => self.dir(&path, report)?,
                Reconcile::RemoveTree => {
                    remove_tree(fs, gate, &path, report);
                }
                Reconcile::Replace => {
                    let entry = target.expect("item da nuvem");
                    match fs.replace(&path, entry) {
                        Ok(()) => report.replaced.push(path),
                        Err(error) => skip(report, path, error),
                    }
                }
                Reconcile::Remove => match fs.remove(&path) {
                    Ok(()) => report.removed.push(path),
                    Err(error) => skip(report, path, error),
                },
            }
        }
        Ok(())
    }
}

fn skip(report: &mut ReconcileReport, path: String, error: MountError) {
    tracing::debug!(caminho = %path, %error, "fica para a próxima");
    report.skipped.push(path);
}

/// Apaga uma pasta que sumiu da nuvem, mas só o que é placeholder. Devolve se a pasta saiu.
fn remove_tree(
    fs: &dyn LocalFs,
    gate: &AccountGate,
    dir: &str,
    report: &mut ReconcileReport,
) -> bool {
    let Ok(items) = fs.scan(dir) else {
        report.skipped.push(dir.to_owned());
        return false;
    };
    let mut empty = true;
    for item in items {
        let path = join(dir, &item.name);
        match plan::tree_child(&item, gate.settled(&item)) {
            TreeChild::Keep => {
                report.kept.push(path);
                empty = false;
            }
            TreeChild::Recurse => {
                if !remove_tree(fs, gate, &path, report) {
                    empty = false;
                }
            }
            TreeChild::Remove => match fs.remove(&path) {
                Ok(()) => report.removed.push(path),
                Err(error) => {
                    skip(report, path, error);
                    empty = false;
                }
            },
        }
    }
    if empty {
        match fs.remove(dir) {
            Ok(()) => {
                report.removed.push(dir.to_owned());
                return true;
            }
            Err(error) => skip(report, dir.to_owned(), error),
        }
    }
    false
}

/// Um arquivo com conteúdo no disco.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedFile {
    pub path: String,
    pub on_disk: u64,
    pub pinned: bool,
    /// Segundos desde 1970: o mais recente entre o último download e o último acesso.
    pub last_used: i64,
}

/// Todos os placeholders com conteúdo no disco. `last_download` devolve quando o app baixou
/// algo do arquivo pela última vez (pela chave de [`key`]).
pub fn cached_files(fs: &dyn LocalFs, last_download: &HashMap<String, i64>) -> Vec<CachedFile> {
    let mut files = Vec::new();
    let mut pending = vec![String::new()];
    while let Some(dir) = pending.pop() {
        let Ok(items) = fs.scan(&dir) else { continue };
        for item in items {
            let path = join(&dir, &item.name);
            let Some(state) = &item.placeholder else {
                continue;
            };
            if item.is_folder {
                pending.push(path);
            } else if state.on_disk > 0 && state.in_sync {
                // Alterado no computador e ainda não enviado não é cache: não conta e não é
                // liberado.
                let downloaded = last_download.get(&key(&path)).copied().unwrap_or(0);
                files.push(CachedFile {
                    last_used: downloaded.max(item.accessed_unix.unwrap_or(0)),
                    on_disk: state.on_disk,
                    pinned: state.pin == Pin::Pinned,
                    path,
                });
            }
        }
    }
    files
}

/// Uso do cache: o que conta para o limite (não fixado) e o que está fixado.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Usage {
    pub cached: u64,
    pub pinned: u64,
    pub files: u64,
}

pub fn usage(files: &[CachedFile]) -> Usage {
    let mut usage = Usage::default();
    for file in files {
        if file.pinned {
            usage.pinned += file.on_disk;
        } else {
            usage.cached += file.on_disk;
        }
        usage.files += 1;
    }
    usage
}

/// Fração do limite a que o cache volta depois de passar dele (folga para não liberar a cada
/// download).
pub const EVICT_TARGET: f64 = 0.9;

/// O que liberar para o cache voltar a [`EVICT_TARGET`] do limite, do usado há mais tempo para o
/// mais recente. Fixados não entram.
pub fn choose_evictions(files: &[CachedFile], limit: u64) -> Vec<&CachedFile> {
    let mut total = usage(files).cached;
    if total <= limit {
        return Vec::new();
    }
    let target = (limit as f64 * EVICT_TARGET) as u64;
    let mut candidates: Vec<&CachedFile> = files.iter().filter(|file| !file.pinned).collect();
    candidates.sort_by_key(|file| file.last_used);
    let mut chosen = Vec::new();
    for file in candidates {
        if total <= target {
            break;
        }
        total = total.saturating_sub(file.on_disk);
        chosen.push(file);
    }
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;
    use mount::PlaceholderState;
    use std::sync::Mutex;

    /// Um disco em memória: caminho → item.
    #[derive(Default)]
    struct FakeFs {
        items: Mutex<Vec<(String, LocalItem)>>,
        busy: Vec<String>,
    }

    impl FakeFs {
        fn add(&self, path: &str, item: LocalItem) {
            self.items.lock().unwrap().push((path.to_owned(), item));
        }
        fn paths(&self) -> Vec<String> {
            let mut paths: Vec<String> = self
                .items
                .lock()
                .unwrap()
                .iter()
                .map(|(path, _)| path.clone())
                .collect();
            paths.sort();
            paths
        }
        fn get(&self, path: &str) -> LocalItem {
            self.items
                .lock()
                .unwrap()
                .iter()
                .find(|(p, _)| p == path)
                .unwrap()
                .1
                .clone()
        }
    }

    fn parent(path: &str) -> &str {
        path.rsplit_once('/').map_or("", |(dir, _)| dir)
    }

    impl LocalFs for FakeFs {
        fn scan(&self, dir: &str) -> Result<Vec<LocalItem>, MountError> {
            Ok(self
                .items
                .lock()
                .unwrap()
                .iter()
                .filter(|(path, _)| parent(path) == dir)
                .map(|(_, item)| item.clone())
                .collect())
        }
        fn remove(&self, path: &str) -> Result<(), MountError> {
            if self.busy.iter().any(|busy| busy == path) {
                return Err(MountError::InUse);
            }
            let mut items = self.items.lock().unwrap();
            assert!(
                !items.iter().any(|(p, _)| parent(p) == path),
                "apagou pasta com conteúdo: {path}"
            );
            items.retain(|(p, _)| p != path);
            Ok(())
        }
        fn replace(&self, path: &str, entry: &Entry) -> Result<(), MountError> {
            let mut items = self.items.lock().unwrap();
            let item = &mut items.iter_mut().find(|(p, _)| p == path).unwrap().1;
            item.size = entry.size;
            item.modified_unix = entry.modified_unix;
            let state = item.placeholder.as_mut().unwrap();
            state.blob = entry.blob.clone();
            state.on_disk = 0;
            Ok(())
        }
        fn dehydrate(&self, path: &str) -> Result<u64, MountError> {
            let mut items = self.items.lock().unwrap();
            let state = items
                .iter_mut()
                .find(|(p, _)| p == path)
                .unwrap()
                .1
                .placeholder
                .as_mut()
                .unwrap();
            Ok(std::mem::take(&mut state.on_disk))
        }
    }

    fn ph(name: &str, size: u64, blob: &str, on_disk: u64) -> LocalItem {
        LocalItem {
            name: name.into(),
            is_folder: false,
            size,
            modified_unix: Some(100),
            accessed_unix: None,
            placeholder: Some(PlaceholderState {
                blob: blob.as_bytes().to_vec(),
                on_disk,
                pin: Pin::Unspecified,
                in_sync: true,
            }),
        }
    }

    fn folder(name: &str) -> LocalItem {
        LocalItem {
            is_folder: true,
            size: 0,
            ..ph(name, 0, "d", 0)
        }
    }

    fn plain(name: &str) -> LocalItem {
        LocalItem {
            placeholder: None,
            ..ph(name, 10, "", 10)
        }
    }

    fn file(name: &str, size: u64, blob: &str) -> Entry {
        Entry {
            name: name.into(),
            is_folder: false,
            size,
            modified_unix: Some(100),
            blob: blob.as_bytes().to_vec(),
        }
    }

    fn dir(name: &str) -> Entry {
        Entry {
            is_folder: true,
            size: 0,
            ..file(name, 0, "d")
        }
    }

    fn cloud(
        tree: &[(&str, Vec<Entry>)],
    ) -> impl Fn(&str) -> Result<Vec<Entry>, BackendError> + use<> {
        let tree: HashMap<String, Vec<Entry>> = tree
            .iter()
            .map(|(dir, entries)| (dir.to_string(), entries.clone()))
            .collect();
        move |dir: &str| Ok(tree.get(dir).cloned().unwrap_or_default())
    }

    #[test]
    fn removes_what_left_the_cloud_and_keeps_local_files() {
        let fs = FakeFs::default();
        fs.add("jogos", folder("jogos"));
        fs.add("jogos/zelda.7z", ph("zelda.7z", 10, "z", 0));
        fs.add("jogos/zelda.srm", plain("zelda.srm"));
        fs.add("jogos/mario.7z", ph("mario.7z", 10, "m", 5));
        let expected = cloud(&[
            ("", vec![dir("jogos")]),
            ("jogos", vec![file("zelda.7z", 10, "z")]),
        ]);

        let report = reconcile(&fs, &expected).unwrap();

        assert_eq!(report.removed, ["jogos/mario.7z"]);
        assert_eq!(fs.paths(), ["jogos", "jogos/zelda.7z", "jogos/zelda.srm"]);
    }

    #[test]
    fn keeps_a_local_rename_the_cloud_does_not_know_yet() {
        let fs = FakeFs::default();
        fs.add("sub2", folder("sub2"));
        fs.add("sub2/a.bin", ph("a.bin", 10, "a", 10));
        fs.add("velho.zip", ph("velho.zip", 10, "x", 10));
        let expected = cloud(&[("", vec![dir("sub"), file("novo.zip", 10, "x")])]);

        let report = reconcile_keeping(
            &fs,
            &expected,
            &|path| path == "sub2",
            &AccountGate::default(),
        )
        .unwrap();

        assert_eq!(report.removed, ["velho.zip"]);
        assert_eq!(fs.paths(), ["sub2", "sub2/a.bin"]);
    }

    #[test]
    fn rename_in_cloud_removes_the_old_name() {
        let fs = FakeFs::default();
        fs.add("velho.zip", ph("velho.zip", 10, "x", 10));
        let expected = cloud(&[("", vec![file("novo.zip", 10, "x")])]);

        let report = reconcile(&fs, &expected).unwrap();

        assert_eq!(report.removed, ["velho.zip"]);
        assert!(fs.paths().is_empty());
    }

    #[test]
    fn changed_content_is_replaced_and_freed() {
        let fs = FakeFs::default();
        fs.add("a.zip", ph("a.zip", 10, "x", 10));
        fs.add("b.zip", ph("b.zip", 10, "y", 10));
        let expected = cloud(&[("", vec![file("A.ZIP", 20, "x"), file("b.zip", 10, "y")])]);

        let report = reconcile(&fs, &expected).unwrap();

        assert_eq!(report.replaced, ["a.zip"]);
        let item = fs.get("a.zip");
        assert_eq!(item.size, 20);
        assert_eq!(item.placeholder.unwrap().on_disk, 0);
        assert_eq!(fs.get("b.zip").placeholder.unwrap().on_disk, 10);
    }

    #[test]
    fn locally_modified_placeholder_is_not_touched() {
        let fs = FakeFs::default();
        let mut item = ph("save.zip", 10, "x", 10);
        item.placeholder.as_mut().unwrap().in_sync = false;
        fs.add("save.zip", item);

        let report = reconcile(&fs, &cloud(&[])).unwrap();

        assert!(report.removed.is_empty());
        assert_eq!(fs.paths(), ["save.zip"]);
    }

    #[test]
    fn deleted_folder_goes_unless_it_has_local_files() {
        let fs = FakeFs::default();
        fs.add("snes", folder("snes"));
        fs.add("snes/a.7z", ph("a.7z", 1, "a", 0));
        fs.add("snes/sub", folder("sub"));
        fs.add("snes/sub/b.7z", ph("b.7z", 1, "b", 0));
        fs.add("gba", folder("gba"));
        fs.add("gba/c.7z", ph("c.7z", 1, "c", 0));
        fs.add("gba/c.srm", plain("c.srm"));

        let report = reconcile(&fs, &cloud(&[])).unwrap();

        assert_eq!(fs.paths(), ["gba", "gba/c.srm"]);
        assert_eq!(report.kept, ["gba/c.srm"]);
        assert!(report.removed.contains(&"snes".to_owned()));
    }

    /// A7: a conta B está ressincronizando (ou sem pasta-base) e o índice ainda não tem os
    /// itens dela. Nada dela sai do disco, inclusive a pasta que só ela tem; o que é da conta A,
    /// pronta, segue a nuvem.
    #[test]
    fn account_not_ready_keeps_its_placeholders() {
        use crate::index::AccountPhase;
        use crate::mount_backend::encode_blob;
        let blob = |account: &str, item: &str| {
            String::from_utf8(encode_blob(account, item, Some(100))).unwrap()
        };
        let fs = FakeFs::default();
        fs.add("jogos", folder("jogos"));
        fs.add("jogos/a.7z", ph("a.7z", 10, &blob("A", "a"), 10));
        fs.add("jogos/b.7z", ph("b.7z", 10, &blob("B", "b"), 10));
        fs.add("filmes", folder("filmes"));
        fs.add("filmes/c.mkv", ph("c.mkv", 10, &blob("B", "c"), 0));
        fs.add("filmes/d.mkv", ph("d.mkv", 10, &blob("A", "d"), 0));
        // O índice só tem a pasta jogos, vazia.
        let expected = cloud(&[("", vec![dir("jogos")])]);
        let phases = HashMap::from([
            ("A".to_owned(), AccountPhase::Ready),
            ("B".to_owned(), AccountPhase::Resync),
        ]);
        let gate = AccountGate::new(["A", "B"], &phases);

        let report = reconcile_keeping(&fs, &expected, &|_| false, &gate).unwrap();

        assert_eq!(
            fs.paths(),
            ["filmes", "filmes/c.mkv", "jogos", "jogos/b.7z"]
        );
        assert_eq!(report.removed, ["jogos/a.7z", "filmes/d.mkv"]);

        // Pronta de novo: o que a listagem completa não trouxe sai.
        let phases = HashMap::from([
            ("A".to_owned(), AccountPhase::Ready),
            ("B".to_owned(), AccountPhase::Ready),
        ]);
        let gate = AccountGate::new(["A", "B"], &phases);
        reconcile_keeping(&fs, &expected, &|_| false, &gate).unwrap();
        assert_eq!(fs.paths(), ["jogos"]);
    }

    #[test]
    fn file_in_use_is_left_for_next_time() {
        let fs = FakeFs {
            busy: vec!["a.zip".into()],
            ..Default::default()
        };
        fs.add("a.zip", ph("a.zip", 10, "x", 10));

        let report = reconcile(&fs, &cloud(&[])).unwrap();

        assert_eq!(report.skipped, ["a.zip"]);
        assert_eq!(fs.paths(), ["a.zip"]);
    }

    #[test]
    fn folder_never_opened_is_not_listed() {
        let fs = FakeFs::default();
        let asked = Mutex::new(Vec::new());
        let expected = |dir: &str| {
            asked.lock().unwrap().push(dir.to_owned());
            Ok(Vec::new())
        };
        reconcile(&fs, &expected).unwrap();
        assert!(asked.lock().unwrap().is_empty());
    }

    fn cached(path: &str, on_disk: u64, last_used: i64, pinned: bool) -> CachedFile {
        CachedFile {
            path: path.into(),
            on_disk,
            pinned,
            last_used,
        }
    }

    #[test]
    fn evicts_least_recently_used_until_target() {
        let files = [
            cached("novo", 40, 300, false),
            cached("velho", 40, 100, false),
            cached("meio", 40, 200, false),
            cached("fixado", 500, 1, true),
        ];
        // 120 de 100: volta para 90 ou menos.
        let chosen: Vec<_> = choose_evictions(&files, 100)
            .into_iter()
            .map(|file| file.path.as_str())
            .collect();
        assert_eq!(chosen, ["velho"]);
        assert!(choose_evictions(&files, 120).is_empty());

        let chosen: Vec<_> = choose_evictions(&files, 50)
            .into_iter()
            .map(|file| file.path.as_str())
            .collect();
        assert_eq!(chosen, ["velho", "meio"]);
    }

    #[test]
    fn usage_separates_pinned() {
        let files = [cached("a", 10, 0, false), cached("b", 5, 0, true)];
        assert_eq!(
            usage(&files),
            Usage {
                cached: 10,
                pinned: 5,
                files: 2
            }
        );
    }

    #[test]
    fn cached_files_uses_latest_of_download_and_access() {
        let fs = FakeFs::default();
        fs.add("jogos", folder("jogos"));
        let mut accessed = ph("a.zip", 10, "a", 4);
        accessed.accessed_unix = Some(500);
        fs.add("jogos/a.zip", accessed);
        fs.add("jogos/b.zip", ph("b.zip", 10, "b", 0));
        fs.add("jogos/c.srm", plain("c.srm"));
        let mut edited = ph("d.sav", 10, "d", 10);
        edited.placeholder.as_mut().unwrap().in_sync = false;
        fs.add("jogos/d.sav", edited);
        let downloads = HashMap::from([(key("Jogos/A.zip"), 900)]);

        let files = cached_files(&fs, &downloads);

        assert_eq!(files, [cached("jogos/a.zip", 4, 900, false)]);
    }
}
