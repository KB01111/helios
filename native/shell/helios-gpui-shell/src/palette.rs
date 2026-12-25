//! Quick Access ranking: how the keyboard palette (`views/palette.rs`) orders apps, open windows, project folders,
//! recent files, Helios commands and Windows Settings pages for a query. Pure and tested; the All apps drawer searches with the same rules.

/// What a result is. The order breaks ties: a window you can switch to beats starting the app again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// A calculator result, always first when the query is a sum.
    Calculation,
    Window,
    App,
    Project,
    File,
    Command,
    Setting,
}

/// One palette result. `keywords` are searched after the title (app name, path, synonyms) at a lower score.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry<T> {
    pub kind: Kind,
    pub title: String,
    pub detail: String,
    pub keywords: String,
    pub target: T,
}

const EXACT: u32 = 1000;
const PREFIX: u32 = 800;
const WORD_PREFIX: u32 = 600;
const INITIALS: u32 = 500;
const CONTAINS: u32 = 400;
const FUZZY: u32 = 100;
/// How much a match in the keywords trails the same match in the title.
const KEYWORD_PENALTY: u32 = 250;

fn is_separator(c: char) -> bool {
    c.is_whitespace() || matches!(c, '-' | '_' | '.' | '/' | '\\' | ':' | '(' | ')' | '[' | ']' | '|' | '–' | '—')
}

/// Byte offsets where words start in `text`.
fn word_starts(text: &str) -> impl Iterator<Item = usize> + '_ {
    let mut previous: Option<char> = None;
    text.char_indices().filter_map(move |(index, c)| {
        let start = !is_separator(c) && previous.is_none_or(is_separator);
        previous = Some(c);
        start.then_some(index)
    })
}

/// How well one lowercase `query` (no spaces) matches lowercase `text`, or `None`.
fn score_token(query: &str, text: &str) -> Option<u32> {
    if query.is_empty() {
        return Some(0);
    }
    if text == query {
        return Some(EXACT);
    }
    if text.starts_with(query) {
        // Shorter names first: "code" ranks "Code" above "Code Insiders".
        let extra = (text.chars().count() - query.chars().count()).min(99) as u32;
        return Some(PREFIX - extra);
    }
    if word_starts(text).any(|start| text[start..].starts_with(query)) {
        return Some(WORD_PREFIX);
    }
    let initials: String = word_starts(text).filter_map(|start| text[start..].chars().next()).collect();
    if query.chars().count() >= 2 && initials.starts_with(query) {
        return Some(INITIALS);
    }
    if text.contains(query) {
        return Some(CONTAINS);
    }
    // A subsequence, with a bonus for letters that follow each other.
    let mut chars = text.chars();
    let mut run = 0u32;
    let mut bonus = 0u32;
    for wanted in query.chars() {
        let mut skipped = false;
        loop {
            match chars.next() {
                Some(c) if c == wanted => break,
                Some(_) => skipped = true,
                None => return None,
            }
        }
        run = if skipped { 0 } else { run + 1 };
        bonus += run;
    }
    Some(FUZZY + bonus.min(199))
}

/// How well `query` matches `text` (both any case). Every word of the query has to match; the weakest decides.
pub fn score(query: &str, text: &str) -> Option<u32> {
    let query = query.trim().to_lowercase();
    let text = text.to_lowercase();
    if query.is_empty() {
        return Some(0);
    }
    let whole = score_token(&query, &text);
    if !query.chars().any(char::is_whitespace) {
        return whole;
    }
    let words = query
        .split_whitespace()
        .map(|token| score_token(token, &text))
        .try_fold(u32::MAX, |weakest, s| s.map(|s| weakest.min(s)));
    whole.max(words)
}

/// The entry's score: its title, or its keywords at a lower score.
pub fn score_entry<T>(query: &str, entry: &Entry<T>) -> Option<u32> {
    let title = score(query, &entry.title);
    let keywords = score(query, &entry.keywords).map(|s| s.saturating_sub(KEYWORD_PENALTY).max(1));
    title.max(keywords)
}

/// Filters and orders `entries` for `query`: best score first, then by kind, then in the order given. An empty
/// query keeps the given order (the caller's "recent and open" list).
pub fn rank<T>(entries: Vec<Entry<T>>, query: &str, limit: usize) -> Vec<Entry<T>> {
    if query.trim().is_empty() {
        return entries.into_iter().take(limit).collect();
    }
    let mut scored: Vec<(u32, usize, Entry<T>)> = entries
        .into_iter()
        .enumerate()
        .filter_map(|(index, entry)| score_entry(query, &entry).map(|score| (score, index, entry)))
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.2.kind.cmp(&b.2.kind)).then(a.1.cmp(&b.1)));
    scored.into_iter().take(limit).map(|(_, _, entry)| entry).collect()
}

/// Results of an asynchronous lookup, scoped to one request generation. Invalidating a query or closing
/// the palette immediately removes the old choices, even when the next query has identical text.
pub struct Lookup<T> {
    generation: u64,
    items: Vec<T>,
}

impl<T> Default for Lookup<T> {
    fn default() -> Self {
        Self { generation: 0, items: Vec::new() }
    }
}

impl<T: PartialEq> Lookup<T> {
    /// Clear the visible results and invalidate every prior request.
    pub fn reset(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.items.clear();
        self.generation
    }

    pub fn is_current(&self, generation: u64) -> bool {
        self.generation == generation
    }

    pub fn items(&self) -> &[T] {
        &self.items
    }

    /// Accept only the current answer. Returns whether the visible choices changed.
    /// Equal current results and stale answers both return false: callers need no redraw.
    pub fn complete(&mut self, generation: u64, items: Vec<T>) -> bool {
        if !self.is_current(generation) || self.items == items {
            return false;
        }
        self.items = items;
        true
    }
}

/// Moves a list selection by `key` (`up`, `down`, `pageup`, `pagedown`, `home`, `end`), wrapping at the ends for
/// single steps so the palette never feels stuck.
pub fn step(selected: usize, count: usize, key: &str, page: usize) -> usize {
    if count == 0 {
        return 0;
    }
    let last = count - 1;
    let selected = selected.min(last);
    match key {
        "up" => selected.checked_sub(1).unwrap_or(last),
        "down" => {
            if selected == last {
                0
            } else {
                selected + 1
            }
        }
        "pageup" => selected.saturating_sub(page.max(1)),
        "pagedown" => (selected + page.max(1)).min(last),
        "home" => 0,
        "end" => last,
        _ => selected,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(kind: Kind, title: &str, keywords: &str) -> Entry<()> {
        Entry { kind, title: title.into(), detail: String::new(), keywords: keywords.into(), target: () }
    }

    fn titles(entries: &[Entry<()>]) -> Vec<&str> {
        entries.iter().map(|e| e.title.as_str()).collect()
    }

    #[test]
    fn scores_exact_prefix_word_initials_contains_and_fuzzy_in_that_order() {
        let exact = score("terminal", "Terminal").unwrap();
        let prefix = score("term", "Terminal").unwrap();
        let word = score("studio", "Visual Studio Code").unwrap();
        let initials = score("vsc", "Visual Studio Code").unwrap();
        let contains = score("ermin", "Terminal").unwrap();
        let fuzzy = score("trml", "Terminal").unwrap();
        assert!(exact > prefix && prefix > word && word > initials && initials > contains && contains > fuzzy);
        assert_eq!(score("xyz", "Terminal"), None);
        assert_eq!(score("", "Terminal"), Some(0));
    }

    #[test]
    fn shorter_names_win_a_shared_prefix() {
        assert!(score("code", "Code").unwrap() > score("code", "Code Insiders").unwrap());
        assert!(score("disc", "Discord").unwrap() > score("disc", "Disc Cleanup Tool").unwrap());
    }

    #[test]
    fn every_query_word_has_to_match() {
        assert_eq!(score("hel dev", "Helios Dev Workspace"), Some(WORD_PREFIX));
        assert!(score("hel dev", "Helios Dev Workspace").unwrap() > score("hel dev", "Shelf Device").unwrap());
        assert_eq!(score("visual studio", "Visual Studio"), Some(EXACT));
        assert_eq!(score("hel xbox", "Helios Dev Workspace"), None);
        assert!(score("  term  ", "Terminal").is_some());
    }

    #[test]
    fn handles_non_ascii_and_separators() {
        assert!(score("örebro", "Karta – Örebro").is_some());
        assert_eq!(score("helios", r"C:\src\helios-xbox"), Some(WORD_PREFIX));
        assert_eq!(score("x", "helios-xbox"), Some(WORD_PREFIX));
    }

    #[test]
    fn keywords_match_below_titles() {
        let by_title = entry(Kind::App, "Sound", "");
        let by_keyword = entry(Kind::Command, "Control Center", "sound volume");
        assert!(score_entry("sound", &by_title).unwrap() > score_entry("sound", &by_keyword).unwrap());
        assert!(score_entry("volume", &by_keyword).is_some());
    }

    #[test]
    fn ranks_by_score_then_kind_then_order() {
        let entries = vec![
            entry(Kind::Command, "Code search", ""),
            entry(Kind::App, "Visual Studio Code", ""),
            entry(Kind::Window, "main.rs - Visual Studio Code", "Visual Studio Code"),
            entry(Kind::App, "Code", ""),
            entry(Kind::App, "Calculator", ""),
        ];
        let ranked = rank(entries, "code", 10);
        assert_eq!(titles(&ranked), ["Code", "Code search", "main.rs - Visual Studio Code", "Visual Studio Code"]);
    }

    #[test]
    fn equal_matches_put_files_after_folders_and_settings_last() {
        let entries = vec![
            entry(Kind::Setting, "Display", "settings screen"),
            entry(Kind::File, "Display", "recent file"),
            entry(Kind::Command, "Display", ""),
            entry(Kind::Project, "Display", ""),
        ];
        let kinds: Vec<Kind> = rank(entries, "display", 10).iter().map(|e| e.kind).collect();
        assert_eq!(kinds, [Kind::Project, Kind::File, Kind::Command, Kind::Setting]);
    }

    #[test]
    fn empty_query_keeps_the_given_order() {
        let entries = vec![entry(Kind::Window, "b", ""), entry(Kind::App, "a", ""), entry(Kind::Command, "c", "")];
        assert_eq!(titles(&rank(entries, " ", 2)), ["b", "a"]);
    }

    #[test]
    fn a_repeated_query_does_not_show_cached_or_late_file_choices() {
        let mut lookup = Lookup::default();
        let first = lookup.reset(); // User searched for a file and selected its result.
        assert!(lookup.complete(first, vec!["old report.txt"]));
        assert_eq!(lookup.items(), ["old report.txt"]);

        let other = lookup.reset(); // Another query, then the original query again.
        assert!(lookup.items().is_empty());
        let repeated = lookup.reset();
        assert!(lookup.items().is_empty());
        assert!(!lookup.is_current(first));
        assert!(!lookup.complete(first, vec!["old report.txt"]));
        assert!(!lookup.complete(other, vec!["different file.txt"]));
        assert!(lookup.items().is_empty());
        assert!(lookup.complete(repeated, vec!["new report.txt"]));
        assert_eq!(lookup.items(), ["new report.txt"]);
        assert!(!lookup.complete(first, vec!["old report.txt"]));
        assert_eq!(lookup.items(), ["new report.txt"]);
    }

    #[test]
    fn a_closed_palette_cannot_be_repopulated_by_an_old_lookup() {
        let mut lookup = Lookup::default();
        let opening = lookup.reset();
        assert!(lookup.complete(opening, vec!["Enabled plugin command"]));
        lookup.reset(); // Close while an old result is still in flight.
        assert!(lookup.items().is_empty());
        assert!(!lookup.complete(opening, vec!["Late plugin command"]));
        let reopened = lookup.reset();
        assert!(lookup.items().is_empty());
        assert!(!lookup.complete(opening, vec!["Disabled plugin command"]));
        // No command is enabled now; the empty response needs no extra redraw.
        assert!(!lookup.complete(reopened, Vec::new()));
        assert!(lookup.items().is_empty());
    }

    #[test]
    fn steps_wrap_for_arrows_and_clamp_for_pages() {
        assert_eq!(step(0, 5, "up", 4), 4);
        assert_eq!(step(4, 5, "down", 4), 0);
        assert_eq!(step(1, 5, "down", 4), 2);
        assert_eq!(step(1, 5, "pagedown", 4), 4);
        assert_eq!(step(3, 5, "pageup", 4), 0);
        assert_eq!(step(3, 5, "home", 4), 0);
        assert_eq!(step(0, 5, "end", 4), 4);
        assert_eq!(step(9, 5, "left", 4), 4);
        assert_eq!(step(0, 0, "down", 4), 0);
    }
}
