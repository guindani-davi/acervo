//! Regras da escrita (fase 4) que não dependem de disco nem de rede: o que fica só no
//! computador, para qual conta vai um arquivo novo e quando uma exclusão precisa de confirmação.

/// Padrões ignorados por padrão: o `.nsp` descomprimido do Eden (a nuvem guarda só o `.nsz`) e
/// arquivos temporários de programas.
pub const DEFAULT_IGNORE: &[&str] = &[
    "*.nsp",
    "~$*",
    "*.tmp",
    "*.part",
    "*.crdownload",
    ".~lock.*",
    "desktop.ini",
    "Thumbs.db",
];

/// Espaço que fica sobrando em cada conta depois de um envio.
pub const RESERVE_BYTES: u64 = 1 << 30;

/// Acima disto, exclusões feitas juntas esperam confirmação na tela Início.
pub const MASS_DELETE_FILES: u64 = 50;
pub const MASS_DELETE_BYTES: u64 = 5 << 30;

/// Arquivos que nunca sobem para a nuvem. O padrão vale para o nome de qualquer parte do
/// caminho (ignorar `cache` ignora tudo dentro de uma pasta `cache`), sem diferença de
/// maiúsculas. Aceita `*` e `?`.
#[derive(Debug, Clone)]
pub struct IgnoreList {
    patterns: Vec<Vec<char>>,
}

impl IgnoreList {
    pub fn new<S: AsRef<str>>(patterns: &[S]) -> Self {
        Self {
            patterns: patterns
                .iter()
                .map(|pattern| pattern.as_ref().trim())
                .filter(|pattern| !pattern.is_empty())
                .map(|pattern| pattern.to_lowercase().chars().collect())
                .collect(),
        }
    }

    /// `path` relativo à pasta do Acervo, com `/`.
    pub fn is_ignored(&self, path: &str) -> bool {
        path.split('/')
            .filter(|part| !part.is_empty())
            .any(|part| self.matches_name(part))
    }

    pub fn matches_name(&self, name: &str) -> bool {
        let name: Vec<char> = name.to_lowercase().chars().collect();
        self.patterns
            .iter()
            .any(|pattern| glob_match(pattern, &name))
    }
}

/// `*` = qualquer sequência, `?` = um caractere.
fn glob_match(pattern: &[char], text: &[char]) -> bool {
    let (mut p, mut t) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some((p, t));
            p += 1;
        } else if let Some((star_p, star_t)) = star {
            p = star_p + 1;
            t = star_t + 1;
            star = Some((star_p, star_t + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&c| c == '*')
}

/// Uma conta que pode receber um arquivo novo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub account_id: String,
    /// Quantas partes do caminho da pasta de destino já existem nesta conta (0 = só a
    /// pasta-base). Quem já tem a pasta inteira tem `depth` igual ao número de partes.
    pub depth: usize,
    /// Espaço livre na conta.
    pub remaining: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlacementError {
    #[error("nenhuma conta conectada")]
    NoAccount,
    #[error(
        "nenhuma conta tem espaço para {needed} bytes (a que tem mais sobra {best} bytes livres)"
    )]
    NoSpace { needed: u64, best: u64 },
}

/// Para qual conta vai um arquivo novo: a que já tem mais da pasta de destino (o ideal é a pasta
/// inteira); entre essas, a de mais espaço livre. Conta que não comporta o arquivo mais a folga é
/// pulada, e aí vale a próxima, mesmo que tenha menos da pasta (as pastas que faltam são criadas
/// nela).
pub fn choose_account(
    candidates: &[Candidate],
    size: u64,
    reserve: u64,
) -> Result<&Candidate, PlacementError> {
    if candidates.is_empty() {
        return Err(PlacementError::NoAccount);
    }
    let mut ordered: Vec<&Candidate> = candidates.iter().collect();
    ordered.sort_by(|a, b| {
        b.depth
            .cmp(&a.depth)
            .then_with(|| b.remaining.cmp(&a.remaining))
    });
    let needed = size.saturating_add(reserve);
    ordered
        .iter()
        .find(|candidate| candidate.remaining >= needed)
        .copied()
        .ok_or_else(|| PlacementError::NoSpace {
            needed: size,
            best: ordered
                .iter()
                .map(|candidate| candidate.remaining)
                .max()
                .unwrap_or(0),
        })
}

/// Exclusões juntas que passam do limite esperam confirmação.
pub fn needs_confirmation(files: u64, bytes: u64) -> bool {
    files > MASS_DELETE_FILES || bytes > MASS_DELETE_BYTES
}

/// `save.srm` → `save (conflito PC).srm`; `leia` → `leia (conflito PC)`.
pub fn conflict_name(name: &str) -> String {
    match name.rfind('.') {
        Some(dot) if dot > 0 => format!("{} (conflito PC){}", &name[..dot], &name[dot..]),
        _ => format!("{name} (conflito PC)"),
    }
}

/// Pasta-pai e nome de um caminho relativo.
pub fn split_path(path: &str) -> (&str, &str) {
    match path.rfind('/') {
        Some(index) => (&path[..index], &path[index + 1..]),
        None => ("", path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_by_name_of_any_part_without_case() {
        let list = IgnoreList::new(DEFAULT_IGNORE);
        assert!(list.is_ignored("Jogos/switch/roms/Pokemon/jogo.NSP"));
        assert!(list.is_ignored("Livros/~$relatorio.docx"));
        assert!(list.is_ignored("Jogos/Desktop.ini"));
        assert!(!list.is_ignored("Jogos/switch/roms/Pokemon/jogo.nsz"));
        assert!(!list.is_ignored("Jogos/retroarch/roms/gb/Pokemon Yellow.srm"));

        let folder = IgnoreList::new(&["cache", "  ", "a?c.bin"]);
        assert!(folder.is_ignored("Jogos/cache/x.bin"));
        assert!(folder.is_ignored("abc.bin"));
        assert!(!folder.is_ignored("abbc.bin"));
        assert!(!folder.is_ignored("Jogos/caches/x.bin"));
    }

    #[test]
    fn glob_handles_stars_in_the_middle() {
        let list = IgnoreList::new(&["*.part*", "a*b*c"]);
        assert!(list.matches_name("filme.mkv.part3"));
        assert!(list.matches_name("aXXbYYc"));
        assert!(list.matches_name("abc"));
        assert!(!list.matches_name("acb"));
    }

    fn candidate(id: &str, depth: usize, remaining: u64) -> Candidate {
        Candidate {
            account_id: id.into(),
            depth,
            remaining,
        }
    }

    #[test]
    fn prefers_the_account_that_has_the_folder_then_the_most_space() {
        let accounts = [
            candidate("A", 1, 900),
            candidate("B", 3, 200),
            candidate("C", 3, 500),
        ];
        assert_eq!(choose_account(&accounts, 100, 0).unwrap().account_id, "C");
        // Nem C nem B comportam: vai para A, que tem só parte da pasta.
        assert_eq!(choose_account(&accounts, 450, 100).unwrap().account_id, "A");
        let without_c = [candidate("A", 1, 900), candidate("B", 3, 200)];
        assert_eq!(choose_account(&without_c, 150, 0).unwrap().account_id, "B");
        assert_eq!(
            choose_account(&accounts, 1000, 0).unwrap_err(),
            PlacementError::NoSpace {
                needed: 1000,
                best: 900
            }
        );
        assert_eq!(
            choose_account(&[], 1, 0).unwrap_err(),
            PlacementError::NoAccount
        );
    }

    #[test]
    fn mass_delete_and_names() {
        assert!(!needs_confirmation(50, 1 << 30));
        assert!(needs_confirmation(51, 0));
        assert!(needs_confirmation(1, 6 << 30));
        assert_eq!(conflict_name("save.srm"), "save (conflito PC).srm");
        assert_eq!(conflict_name("leia"), "leia (conflito PC)");
        assert_eq!(conflict_name(".config"), ".config (conflito PC)");
        assert_eq!(split_path("a/b/c.txt"), ("a/b", "c.txt"));
        assert_eq!(split_path("c.txt"), ("", "c.txt"));
    }
}
