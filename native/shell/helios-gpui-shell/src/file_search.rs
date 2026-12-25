//! Files for Quick Access beyond the recent ones:
//!
//! - **Paths:** typing `C:\src\`, `~\Documents\re` or `%USERPROFILE%\Downloads` lists that one folder's entries
//!   matching what follows the last separator (at most 200 read, never a crawl), as the hub's palette does.
//! - **Windows Search:** any other query of three characters or more asks the Windows Search index for files under the
//!   user's profile whose name matches (`Windows.Storage.Search`, indexer only, so it never walks the disk;
//!   with the indexer off it finds nothing).

use std::path::{Path, PathBuf};

/// The most raw folder entries considered for results, before one lookahead.
const MAX_ENTRIES: usize = 200;

/// One file or folder found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub path: PathBuf,
    pub folder: bool,
}

impl Found {
    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.display().to_string())
    }
}

/// The local path a query names (`~` is the profile, `%VARS%` expand), or `None` when it is not a drive path. UNC
/// paths are refused: listing a share can stall or ask for credentials.
pub fn expand(query: &str, home: &Path, var: impl Fn(&str) -> Option<String>) -> Option<String> {
    let mut text = query.trim().trim_matches('"').to_string();
    if let Some(rest) = text.strip_prefix('~') {
        text = format!("{}{rest}", home.display());
    }
    if text.contains('%') {
        let mut expanded = String::new();
        let mut parts = text.split('%');
        expanded.push_str(parts.next().unwrap_or_default());
        let mut inside = true;
        for part in parts {
            if inside {
                match var(part) {
                    Some(value) => expanded.push_str(&value),
                    None => {
                        expanded.push('%');
                        expanded.push_str(part);
                        expanded.push('%');
                    }
                }
            } else {
                expanded.push_str(part);
            }
            inside = !inside;
        }
        text = expanded;
    }
    let bytes = text.as_bytes();
    let drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    (drive && !text.starts_with(r"\\")).then_some(text)
}

/// Splits a typed path into the folder to list and the filter for its entries.
pub fn split(path: &str) -> (PathBuf, String) {
    if path.len() == 2 {
        return (PathBuf::from(format!("{path}\\")), String::new());
    }
    if path.ends_with(['\\', '/']) {
        return (PathBuf::from(path), String::new());
    }
    let path = Path::new(path);
    let folder = path.parent().map(Path::to_path_buf).unwrap_or_else(|| path.to_path_buf());
    let filter = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    (folder, filter)
}

/// The entries of the folder a typed path names that match its last part (case-insensitive substring), folders
/// first. Hidden and system entries are left out. A directory read error returns no completions.
pub fn list(path: &str) -> Vec<Found> {
    let (folder, filter) = split(path);
    let filter = filter.to_lowercase();
    scan_folder(&folder, Some(&filter)).map(|listing| listing.items).unwrap_or_default()
}

#[derive(Debug)]
pub struct Listing {
    pub items: Vec<Found>,
    pub truncated: bool,
}

/// A bounded snapshot for the Files view, including dotfiles that its filter can reveal.
pub fn read_folder(folder: &Path) -> std::io::Result<Listing> {
    scan_folder(folder, None)
}

fn scan_folder(folder: &Path, filter: Option<&str>) -> std::io::Result<Listing> {
    let (mut found, truncated) = bounded_entries(std::fs::read_dir(folder)?, |entry| {
        if hidden(&entry, filter.is_some()) {
            return None;
        }
        if let Some(filter) = filter {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if (name.starts_with('.') && !filter.starts_with('.'))
                || (!filter.is_empty() && !name.to_lowercase().contains(filter))
            {
                return None;
            }
        }
        // Keep the original OS path even when its display name is lossy.
        Some(Found { folder: entry.file_type().is_ok_and(|t| t.is_dir()), path: entry.path() })
    })?;
    let filter = filter.unwrap_or_default();
    found.sort_by(|a, b| {
        let starts = |f: &Found| !filter.is_empty() && f.name().to_lowercase().starts_with(filter);
        b.folder
            .cmp(&a.folder)
            .then(starts(b).cmp(&starts(a)))
            .then_with(|| a.name().to_lowercase().cmp(&b.name().to_lowercase()))
    });
    Ok(Listing { items: found, truncated })
}

// Apply the cap before filtering. The one extra entry tells us if the read was truncated.
fn bounded_entries<T>(
    mut entries: impl Iterator<Item = std::io::Result<T>>,
    mut include: impl FnMut(T) -> Option<Found>,
) -> std::io::Result<(Vec<Found>, bool)> {
    let mut found = Vec::new();
    for entry in entries.by_ref().take(MAX_ENTRIES) {
        found.extend(include(entry?));
    }
    Ok((found, entries.next().transpose()?.is_some()))
}

#[cfg(windows)]
fn hidden(entry: &std::fs::DirEntry, _completing: bool) -> bool {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN: u32 = 0x2;
    const SYSTEM: u32 = 0x4;
    entry.metadata().is_ok_and(|m| m.file_attributes() & (HIDDEN | SYSTEM) != 0)
}

#[cfg(not(windows))]
fn hidden(entry: &std::fs::DirEntry, completing: bool) -> bool {
    completing && entry.file_name().to_string_lossy().starts_with('.')
}

/// The Advanced Query Syntax for files whose name contains every word of the query (not their contents or folders,
/// which drown a name in matches from deep inside projects).
pub fn name_filter(query: &str) -> String {
    query
        .split_whitespace()
        .map(|word| format!("System.FileName:~=\"{}\"", word.replace('"', "")))
        .collect::<Vec<_>>()
        .join(" AND ")
}

/// Whether a query should go to Windows Search: long enough to be specific, and not a path, a command word or a sum.
pub fn searchable(query: &str) -> bool {
    let query = query.trim();
    query.chars().count() >= 3
        && !query.contains(['\\', '/', ':'])
        && !(crate::calc::looks_like_math(query) && crate::calc::evaluate(query).is_some())
}

// WinRust's common/src/search/mod.rs prioritizes good filename matches before returning a fixed-size list
// (HuhDept/WinRust add12935, MIT OR Apache-2.0). Use Helios's existing pure scorer on the user's own Windows
// Search results; never contact WinRust's privileged MFT service or walk another profile.
#[cfg(any(windows, test))]
fn index_candidate_limit(limit: u32) -> u32 {
    limit.saturating_mul(4).min(64)
}

#[cfg(any(windows, test))]
fn rank_index_results(mut found: Vec<Found>, query: &str, limit: u32) -> Vec<Found> {
    let mut seen = std::collections::HashSet::new();
    found.retain(|file| seen.insert(file.path.clone()));
    // Stable sort preserves Windows Search's newest-first order for equally relevant filenames.
    found.sort_by_cached_key(|file| {
        let name = file.name();
        let stem = file.path.file_stem().map(|name| name.to_string_lossy());
        let score =
            crate::palette::score(query, &name).max(stem.as_deref().and_then(|s| crate::palette::score(query, s)));
        std::cmp::Reverse(score)
    });
    found.truncate(limit.min(64) as usize);
    found
}

#[cfg(windows)]
pub use imp::*;

#[cfg(windows)]
mod imp {
    use std::path::{Path, PathBuf};

    use windows::Storage::Search::{FolderDepth, IndexerOption, QueryOptions, SortEntry};
    use windows::Storage::StorageFolder;
    use windows::core::HSTRING;

    use super::Found;

    /// The files under `root` that Windows Search matches by name, at most `limit` (bounded to 64).
    pub fn indexed(root: &Path, query: &str, limit: u32) -> Vec<Found> {
        if limit == 0 {
            return Vec::new();
        }
        let read = || -> windows::core::Result<Vec<Found>> {
            let folder = StorageFolder::GetFolderFromPathAsync(&HSTRING::from(root.as_os_str()))?.join()?;
            let options = QueryOptions::new()?;
            options.SetIndexerOption(IndexerOption::OnlyUseIndexer)?;
            options.SetFolderDepth(FolderDepth::Deep)?;
            options.SetUserSearchFilter(&HSTRING::from(super::name_filter(query)))?;
            // Newest first: the file you are after is usually one you worked on lately.
            options
                .SortOrder()?
                .Append(&SortEntry { PropertyName: HSTRING::from("System.DateModified"), AscendingOrder: false })?;
            let results = folder
                .CreateFileQueryWithOptions(&options)?
                .GetFilesAsync(0, super::index_candidate_limit(limit))?
                .join()?;
            let found = results
                .into_iter()
                .filter_map(|file| file.Path().ok())
                .map(|path| Found { path: PathBuf::from(path.to_string()), folder: false })
                .collect();
            Ok(super::rank_index_results(found, query, limit))
        };
        read().unwrap_or_else(|error| {
            // Indexer off, no access or a broken index: the search shows nothing, and the log says why.
            eprintln!("helios-gpui-shell: Windows Search for files failed: {error}");
            Vec::new()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(name: &str) -> Option<String> {
        (name.eq_ignore_ascii_case("USERPROFILE")).then(|| r"C:\Users\me".to_string())
    }

    #[test]
    fn paths_expand_home_and_variables_and_refuse_shares() {
        let home = Path::new(r"C:\Users\me");
        assert_eq!(expand(r"~\Documents", home, vars).as_deref(), Some(r"C:\Users\me\Documents"));
        assert_eq!(expand(r"%USERPROFILE%\Downloads", home, vars).as_deref(), Some(r"C:\Users\me\Downloads"));
        assert_eq!(expand(r#""D:\src""#, home, vars).as_deref(), Some(r"D:\src"));
        assert_eq!(expand(r"\\server\share", home, vars), None);
        assert_eq!(expand("photoshop", home, vars), None);
        assert_eq!(expand(r"%NOPE%\x", home, vars), None, "an unknown variable stays and is not a drive path");
    }

    #[test]
    fn a_typed_path_splits_into_folder_and_filter() {
        assert_eq!(split("C:"), (PathBuf::from(r"C:\"), String::new()));
        assert_eq!(split(r"C:\src\"), (PathBuf::from(r"C:\src\"), String::new()));
        assert_eq!(split(r"C:\src\hel"), (PathBuf::from(r"C:\src"), "hel".to_string()));
    }

    #[test]
    fn lists_a_folder_with_folders_first() {
        let dir = std::env::temp_dir().join(format!("helios-file-search-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("beta")).unwrap();
        std::fs::write(dir.join("alpha.txt"), "a").unwrap();
        std::fs::write(dir.join("beta.txt"), "b").unwrap();
        std::fs::create_dir_all(dir.join(".cache")).unwrap();
        let all = list(&format!("{}\\", dir.display()));
        let names: Vec<String> = all.iter().map(Found::name).collect();
        assert_eq!(names, ["beta", "alpha.txt", "beta.txt"]);
        let filtered: Vec<String> = list(&format!("{}\\bet", dir.display())).iter().map(Found::name).collect();
        assert_eq!(filtered, ["beta", "beta.txt"]);
        let dotted: Vec<String> = list(&format!(r"{}\.ca", dir.display())).iter().map(Found::name).collect();
        assert_eq!(dotted, [".cache"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn desktop_listing_distinguishes_empty_missing_and_truncated() {
        let dir = std::env::temp_dir().join(format!("helios-listing-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        assert!(read_folder(&dir).unwrap().items.is_empty());
        for i in 0..MAX_ENTRIES {
            std::fs::write(dir.join(format!(".{i}")), []).unwrap();
        }
        let full = read_folder(&dir).unwrap();
        assert_eq!(full.items.len(), MAX_ENTRIES);
        assert!(!full.truncated);
        std::fs::write(dir.join("extra"), []).unwrap();
        let capped = read_folder(&dir).unwrap();
        assert!(capped.truncated);
        assert_eq!(capped.items.len(), MAX_ENTRIES);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(read_folder(&dir).is_err());
    }

    #[test]
    fn bounded_read_checks_errors_through_lookahead_even_when_nothing_matches() {
        use std::io::{Error, ErrorKind};

        for fail_at in [0, MAX_ENTRIES - 1, MAX_ENTRIES, MAX_ENTRIES + 1] {
            let entries =
                (0..=fail_at).map(|i| if i == fail_at { Err(Error::from(ErrorKind::PermissionDenied)) } else { Ok(i) });
            let result = bounded_entries(entries, |_| None);
            if fail_at <= MAX_ENTRIES {
                assert_eq!(result.unwrap_err().kind(), ErrorKind::PermissionDenied);
            } else {
                let (items, truncated) = result.unwrap();
                assert!(items.is_empty() && truncated);
            }
        }
    }

    #[test]
    fn index_candidate_limit_is_bounded_even_for_large_requests() {
        assert_eq!(index_candidate_limit(0), 0);
        assert_eq!(index_candidate_limit(8), 32);
        assert_eq!(index_candidate_limit(u32::MAX), 64);
    }

    #[test]
    fn index_ranking_keeps_exact_name_matches_beyond_newest_results() {
        let mut candidates: Vec<Found> =
            (0..12).map(|n| Found { path: PathBuf::from(format!("budget-draft-{n}.txt")), folder: false }).collect();
        let exact = Found { path: PathBuf::from("Budget.txt"), folder: false };
        candidates.push(exact.clone());
        let ranked = rank_index_results(candidates, "budget", 8);
        assert_eq!(ranked.len(), 8);
        assert_eq!(ranked[0], exact);
    }

    #[test]
    fn index_ranking_preserves_recency_for_ties_and_removes_duplicate_paths() {
        let first = Found { path: PathBuf::from("a").join("budget.txt"), folder: false };
        let second = Found { path: PathBuf::from("b").join("budget.txt"), folder: false };
        let ranked = rank_index_results(vec![second.clone(), first.clone(), second.clone()], "BUDGET", 3);
        assert_eq!(ranked, [second, first]);
    }

    #[test]
    fn only_specific_queries_go_to_windows_search() {
        assert!(searchable("budget"));
        assert!(!searchable("ab"));
        assert!(!searchable(r"C:\src"));
        assert!(!searchable("12*7"));
    }

    #[cfg(windows)]
    #[test]
    fn asks_the_index_on_this_pc() {
        let home = std::env::var("USERPROFILE").map(PathBuf::from).unwrap();
        let started = std::time::Instant::now();
        let found = indexed(&home, "helios", 8);
        eprintln!(
            "{} indexed results in {:?}: {:?}",
            found.len(),
            started.elapsed(),
            found.iter().map(Found::name).collect::<Vec<_>>()
        );
    }
}
