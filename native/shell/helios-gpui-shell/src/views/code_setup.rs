//! Configure Code workspace: Quick Access's page for the three apps the Code workspace opens. It lists the editor,
//! browser and AI app with what each is now (the default, an installed app, or one that is gone), shows where each
//! lands, and saves to `codeEditor`, `codeBrowser` and `codeAi` in `shell-state.json`. Saving starts nothing;
//! *Open Code workspace* is its own row. Everything is a keyboard row: the arrows and Tab move, Enter chooses, and
//! Escape steps back (the app list, then Quick Access's results, then closes).
//!
//! The state here is plain data so its keyboard behavior is tested without a window; `Palette` renders it.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, ElementId, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, Role,
    ScrollHandle, StatefulInteractiveElement, Styled, div, px,
};
use helios_theme::Theme;

use super::palette::{Glyph, Palette, hint, row_icon};
use crate::store::Store;
use crate::theme::{glyph, hsla, icon};
use crate::tiler::Choice;

pub const TITLE: &str = "Configure Code workspace";
const ROLE_NAMES: [&str; 3] = ["Editor", "Browser", "AI"];
const ROLE_PLACES: [&str; 3] = ["left", "top right", "bottom right"];
const ROW_HEIGHT: f32 = 44.;
const VISIBLE_PICKS: usize = 6;
/// Most rows the app list builds per render. Typing narrows any catalog to a few rows, so this only bounds the
/// unfiltered list (and the work of laying out its icons); the saved choice is listed even when it falls past it.
const PICK_LIMIT: usize = 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Role(usize),
    Save,
    Open,
    Reset,
}

const ROWS: [Row; 6] = [Row::Role(0), Row::Role(1), Row::Role(2), Row::Save, Row::Open, Row::Reset];

/// An app a role can be: `value` is what is saved (empty: the default).
#[derive(Clone, Debug, PartialEq)]
pub struct Pick {
    pub value: String,
    pub name: String,
    pub glyph: Glyph,
}

pub struct Picker {
    pub role: usize,
    pub query: String,
    pub selected: usize,
    pub scroll: ScrollHandle,
}

/// What a key or click asks the palette to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Nothing,
    /// The draft changed: describe its values again.
    Changed,
    Save,
    Open,
}

pub struct CodeSetup {
    /// What `shell-state.json` holds.
    pub saved: [String; 3],
    pub draft: [String; 3],
    /// The draft values described: default, installed, or gone.
    pub choices: [Choice; 3],
    /// The app each role gets with nothing chosen, and its name.
    pub defaults: [Option<(String, String)>; 3],
    /// Installed apps, by name.
    pub apps: Vec<Pick>,
    pub selected: usize,
    pub picker: Option<Picker>,
}

impl CodeSetup {
    pub fn new(saved: [String; 3], defaults: [Option<(String, String)>; 3], apps: Vec<Pick>) -> Self {
        Self {
            draft: saved.clone(),
            saved,
            choices: [Choice::Default, Choice::Default, Choice::Default],
            defaults,
            apps,
            selected: 0,
            picker: None,
        }
    }

    pub fn row(&self) -> Row {
        ROWS[self.selected.min(ROWS.len() - 1)]
    }

    pub fn dirty(&self) -> bool {
        self.draft != self.saved
    }

    /// The role the preview highlights: the one being chosen, else the selected role row.
    pub fn focused_role(&self) -> Option<usize> {
        self.picker.as_ref().map(|p| p.role).or(match self.row() {
            Row::Role(role) => Some(role),
            _ => None,
        })
    }

    /// A role the workspace cannot fill as things stand: its app is gone, or nothing is chosen and nothing found.
    pub fn unfilled(&self, role: usize) -> bool {
        match self.choices[role] {
            Choice::App(_) => false,
            Choice::Missing(_) => true,
            Choice::Default => self.defaults[role].is_none(),
        }
    }

    /// The name shown for a role: the chosen app, or the default's.
    pub fn role_name(&self, role: usize) -> String {
        match &self.choices[role] {
            Choice::App(name) | Choice::Missing(name) => name.clone(),
            Choice::Default => {
                self.defaults[role].as_ref().map_or_else(|| "Nothing found".to_owned(), |(_, n)| n.clone())
            }
        }
    }

    /// The picker's rows for its query: the default first (unless typing), then installed apps that match.
    pub fn picks(&self) -> Vec<Pick> {
        let Some(picker) = &self.picker else { return Vec::new() };
        let mut picks = Vec::new();
        if picker.query.trim().is_empty() {
            let default = self.defaults[picker.role].as_ref();
            picks.push(Pick {
                value: String::new(),
                name: match default {
                    Some((_, name)) => format!("Default ({name})"),
                    None => "Default (none found)".to_owned(),
                },
                glyph: default.and_then(|(value, _)| self.app_glyph(value)).unwrap_or(Glyph::Static(glyph::SETTINGS)),
            });
            picks.extend(self.apps.iter().take(PICK_LIMIT).cloned());
            // The saved choice is always listed, so opening the list never preselects Default in its place: its
            // Start entry when that is past the limit, else a row of its own (an updated or off-Start path).
            let current = self.draft[picker.role].trim();
            if !current.is_empty() && !picks.iter().any(|p| p.value == current) {
                picks.push(self.apps.iter().find(|p| p.value == current).cloned().unwrap_or_else(|| Pick {
                    value: current.to_owned(),
                    name: self.role_name(picker.role),
                    glyph: self.app_glyph(current).unwrap_or_else(|| self.role_glyph(picker.role)),
                }));
            }
        } else {
            let mut scored: Vec<(u32, &Pick)> = self
                .apps
                .iter()
                .filter_map(|p| crate::palette::score(&picker.query, &p.name).map(|score| (score, p)))
                .collect();
            scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.to_lowercase().cmp(&b.1.name.to_lowercase())));
            picks.extend(scored.into_iter().take(PICK_LIMIT).map(|(_, p)| p.clone()));
        }
        picks
    }

    fn app_glyph(&self, value: &str) -> Option<Glyph> {
        self.apps.iter().find(|p| helios_tiling::template::same_app(&p.value, value)).map(|p| p.glyph.clone())
    }

    /// The icon a role shows: its app's, else a generic one.
    pub fn role_glyph(&self, role: usize) -> Glyph {
        let value = if self.draft[role].trim().is_empty() {
            self.defaults[role].as_ref().map(|(v, _)| v.as_str()).unwrap_or_default()
        } else {
            self.draft[role].as_str()
        };
        self.app_glyph(value).unwrap_or(Glyph::Static(match role {
            0 => glyph::CODE,
            1 => glyph::MONITOR,
            _ => glyph::BOLT,
        }))
    }

    /// Swaps in a refreshed app list, keeping the open list's highlight on the same app (or the closest row).
    pub fn set_apps(&mut self, apps: Vec<Pick>, defaults: [Option<(String, String)>; 3]) {
        let highlighted =
            self.picker.as_ref().and_then(|p| self.picks().get(p.selected).map(|pick| pick.value.clone()));
        self.apps = apps;
        self.defaults = defaults;
        let picks = self.picks();
        if let (Some(picker), Some(value)) = (self.picker.as_mut(), highlighted) {
            picker.selected = picks
                .iter()
                .position(|p| p.value == value)
                .unwrap_or(picker.selected.min(picks.len().saturating_sub(1)));
            picker.scroll.scroll_to_item(picker.selected);
        }
    }

    fn open_picker(&mut self, role: usize) {
        self.picker = Some(Picker { role, query: String::new(), selected: 0, scroll: ScrollHandle::new() });
        let current = self.draft[role].trim().to_owned();
        let selected =
            if current.is_empty() { 0 } else { self.picks().iter().position(|p| p.value == current).unwrap_or(0) };
        if let Some(picker) = &mut self.picker {
            picker.selected = selected;
            picker.scroll.scroll_to_item(selected);
        }
    }

    /// Runs the selected row (Enter, Space or a click).
    pub fn activate(&mut self) -> Outcome {
        if self.picker.is_some() {
            return self.choose();
        }
        match self.row() {
            Row::Role(role) => {
                self.open_picker(role);
                Outcome::Nothing
            }
            Row::Save => Outcome::Save,
            Row::Open => Outcome::Open,
            Row::Reset => {
                if self.draft.iter().all(|v| v.trim().is_empty()) {
                    return Outcome::Nothing;
                }
                self.draft = Default::default();
                Outcome::Changed
            }
        }
    }

    fn choose(&mut self) -> Outcome {
        let picks = self.picks();
        let Some(picker) = self.picker.take() else { return Outcome::Nothing };
        self.selected = picker.role;
        match picks.get(picker.selected) {
            Some(pick) => {
                self.draft[picker.role] = pick.value.clone();
                Outcome::Changed
            }
            None => Outcome::Nothing,
        }
    }

    /// Escape: closes the app list and returns to its role. False when there is nothing to close here.
    pub fn back(&mut self) -> bool {
        match self.picker.take() {
            Some(picker) => {
                self.selected = picker.role;
                true
            }
            None => false,
        }
    }

    pub fn key(&mut self, key: &str, typed: Option<&str>, shift: bool) -> Outcome {
        let count = if self.picker.is_some() { self.picks().len() } else { ROWS.len() };
        let movement = match key {
            "tab" if shift => Some("up"),
            "tab" => Some("down"),
            key @ ("up" | "down" | "pageup" | "pagedown" | "home" | "end") => Some(key),
            _ => None,
        };
        if let Some(movement) = movement {
            let current = self.picker.as_ref().map_or(self.selected, |p| p.selected);
            let next = match movement {
                "home" => 0,
                "end" => count.saturating_sub(1),
                other => crate::palette::step(current, count, other, VISIBLE_PICKS - 1),
            };
            match &mut self.picker {
                Some(picker) => {
                    picker.selected = next;
                    picker.scroll.scroll_to_item(next);
                }
                None => self.selected = next,
            }
            return Outcome::Nothing;
        }
        match key {
            "enter" => return self.activate(),
            "space" if self.picker.as_ref().is_none_or(|p| p.query.is_empty()) => return self.activate(),
            _ => {}
        }
        let Some(picker) = &mut self.picker else { return Outcome::Nothing };
        if key == "backspace" {
            picker.query.pop();
        } else if let Some(typed) = typed.filter(|c| c.chars().all(|c| !c.is_control()))
            && picker.query.chars().count() < 64
        {
            picker.query.push_str(typed);
        } else {
            return Outcome::Nothing;
        }
        picker.selected = 0;
        picker.scroll.scroll_to_item(0);
        Outcome::Nothing
    }
}

fn row_detail(setup: &CodeSetup, row: Row) -> String {
    match row {
        Row::Role(role) => {
            let place = ROLE_PLACES[role];
            match &setup.choices[role] {
                Choice::Default => match &setup.defaults[role] {
                    Some((_, name)) => format!("{name} (default), {place}"),
                    None => "No app found: choose one".to_owned(),
                },
                Choice::App(name) => format!("{name}, {place}"),
                Choice::Missing(name) => format!("{name} is not installed: choose another"),
            }
        }
        Row::Save if setup.dirty() => "Unsaved changes. Saving starts nothing".to_owned(),
        Row::Save => "Saved in shell-state.json".to_owned(),
        Row::Open if setup.dirty() => "Saves, then opens the three apps".to_owned(),
        Row::Open => "Editor left, browser top right, AI bottom right".to_owned(),
        Row::Reset => "Back to the defaults; save to keep".to_owned(),
    }
}

fn row_title(row: Row) -> &'static str {
    match row {
        Row::Role(role) => ROLE_NAMES[role],
        Row::Save => "Save",
        Row::Open => "Open Code workspace",
        Row::Reset => "Reset to defaults",
    }
}

fn row_action(row: Row) -> &'static str {
    match row {
        Row::Role(_) => "Change",
        Row::Save | Row::Open | Row::Reset => "Run",
    }
}

fn option_row(t: &Theme, id: ElementId, selected: bool, index: usize, count: usize) -> gpui::Stateful<gpui::Div> {
    let accent = hsla(t.color.accent);
    div()
        .id(id)
        .role(Role::ListBoxOption)
        .aria_selected(selected)
        .aria_position_in_set(index + 1)
        .aria_size_of_set(count)
        .when(selected, |row| row.aria_active_descendant())
        .h(px(ROW_HEIGHT))
        .flex_none()
        .px(px(10.))
        .flex()
        .items_center()
        .gap(px(12.))
        .rounded(px(t.metrics.control_radius + 2.))
        .cursor_pointer()
        .border_1()
        .when(selected, |row| row.bg(accent.opacity(0.20)).border_color(accent.opacity(0.85)))
        .when(!selected, |row| row.border_color(gpui::transparent_black()))
        .hover(|s| s.bg(gpui::white().opacity(0.05)))
}

fn texts(t: &Theme, title: String, detail: String, warn: bool) -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(
            div()
                .truncate()
                .text_size(px(t.type_scale.body))
                .font_weight(FontWeight::MEDIUM)
                .text_color(hsla(t.color.text_primary))
                .child(title),
        )
        .child(
            div()
                .truncate()
                .text_size(px(11.5))
                .text_color(if warn { hsla(t.color.warn) } else { hsla(t.color.text_secondary) })
                .child(detail),
        )
}

/// The three tiles as the workspace lays them out, named with the draft's apps.
fn preview(setup: &CodeSetup, t: &Theme) -> impl IntoElement {
    let accent = hsla(t.color.accent);
    let tile = |role: usize| {
        let focused = setup.focused_role() == Some(role);
        let missing = matches!(setup.choices[role], Choice::Missing(_));
        div()
            .flex_1()
            .min_w_0()
            .p(px(8.))
            .flex()
            .flex_col()
            .justify_end()
            .rounded(px(t.metrics.control_radius))
            .bg(accent.opacity(if focused { 0.16 } else { 0.06 }))
            .border_1()
            .border_color(if focused { accent.opacity(0.9) } else { hsla(t.color.hairline) })
            .child(
                div()
                    .text_size(px(10.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(t.color.eyebrow))
                    .child(ROLE_NAMES[role].to_uppercase()),
            )
            .child(
                div()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(if missing { hsla(t.color.warn) } else { hsla(t.color.text_primary) })
                    .child(if missing {
                        format!("{} (missing)", setup.role_name(role))
                    } else {
                        setup.role_name(role)
                    }),
            )
    };
    let label = format!(
        "Layout: {} on the left, {} top right, {} bottom right",
        setup.role_name(0),
        setup.role_name(1),
        setup.role_name(2)
    );
    div()
        .id("code-setup-preview")
        .role(Role::Image)
        .aria_label(label)
        .mx(px(16.))
        .mt(px(12.))
        .h(px(112.))
        .flex()
        .gap(px(6.))
        .child(div().w(gpui::relative(0.55)).flex().child(tile(0)))
        .child(div().flex_1().flex().flex_col().gap(px(6.)).child(tile(1)).child(tile(2)))
}

/// The page's children inside Quick Access's panel: header, preview, rows or app list, and key hints.
pub fn render(setup: &CodeSetup, store: &Entity<Store>, t: &Theme, cx: &mut Context<Palette>) -> Vec<AnyElement> {
    let header_title = match &setup.picker {
        Some(picker) => format!("Choose the {}", ["editor", "browser", "AI app"][picker.role]),
        None => TITLE.to_owned(),
    };
    let header = div()
        .h(px(52.))
        .px(px(18.))
        .flex()
        .items_center()
        .gap(px(12.))
        .border_b_1()
        .border_color(hsla(t.color.divider))
        .child(icon(glyph::CODE, 16., hsla(t.color.accent_bright)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(16.))
                .text_color(hsla(t.color.text_primary))
                .child(header_title),
        )
        .child(hint(t, "Esc", "Back"));

    let list = match &setup.picker {
        Some(picker) => {
            let picks = setup.picks();
            let count = picks.len();
            let query: String =
                if picker.query.is_empty() { "Type to filter installed apps".into() } else { picker.query.clone() };
            let rows: Vec<AnyElement> = picks
                .iter()
                .enumerate()
                .map(|(index, pick)| {
                    let selected = index == picker.selected;
                    let current = pick.value == setup.draft[picker.role].trim();
                    option_row(t, ElementId::NamedInteger("code-pick".into(), index as u64), selected, index, count)
                        .aria_label(pick.name.clone())
                        .when(current, |row| row.aria_description("Current choice"))
                        .on_click(cx.listener(move |this, _: &gpui::ClickEvent, window, cx| {
                            if let Some(setup) = this.code.as_mut()
                                && let Some(picker) = setup.picker.as_mut()
                            {
                                picker.selected = index;
                            }
                            this.code_activate(window, cx);
                        }))
                        .child(row_icon(t, store, &pick.glyph, cx))
                        .child(texts(
                            t,
                            pick.name.clone(),
                            if current { "Current".into() } else { String::new() },
                            false,
                        ))
                        .into_any_element()
                })
                .collect();
            div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .id("code-setup-filter")
                        .role(Role::SearchInput)
                        .aria_label(format!("Filter apps for the {} role", ROLE_NAMES[picker.role]))
                        .aria_value(picker.query.clone())
                        .aria_placeholder("Type to filter installed apps")
                        .mx(px(16.))
                        .mt(px(10.))
                        .h(px(32.))
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .rounded(px(t.metrics.control_radius))
                        .border_1()
                        .border_color(hsla(t.color.hairline))
                        .child(icon(glyph::SEARCH, 13., hsla(t.color.text_secondary)))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(13.))
                                .text_color(if picker.query.is_empty() {
                                    hsla(t.color.text_secondary)
                                } else {
                                    hsla(t.color.text_primary)
                                })
                                .child(query),
                        ),
                )
                .child(
                    div()
                        .id("code-setup-apps")
                        .role(Role::ListBox)
                        .aria_label(if count == 0 { "No apps match" } else { "Installed apps" })
                        .max_h(px(ROW_HEIGHT * VISIBLE_PICKS as f32 + 16.))
                        .overflow_y_scroll()
                        .track_scroll(&picker.scroll)
                        .p(px(8.))
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .children(rows)
                        .when(count == 0, |this| {
                            this.child(
                                div()
                                    .h(px(ROW_HEIGHT))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(13.))
                                    .text_color(hsla(t.color.text_secondary))
                                    .child("No installed app matches. Backspace to edit."),
                            )
                        }),
                )
                .into_any_element()
        }
        None => {
            let count = ROWS.len();
            let rows: Vec<AnyElement> = ROWS
                .iter()
                .enumerate()
                .map(|(index, &row)| {
                    let selected = index == setup.selected;
                    let detail = row_detail(setup, row);
                    let warn = matches!(row, Row::Role(role) if setup.unfilled(role));
                    let glyph = match row {
                        Row::Role(role) => setup.role_glyph(role),
                        Row::Save => Glyph::Static(glyph::CHECK),
                        Row::Open => Glyph::Static(glyph::TILING),
                        Row::Reset => Glyph::Static(glyph::CLOSE),
                    };
                    let title = row_title(row);
                    option_row(t, ElementId::NamedInteger("code-row".into(), index as u64), selected, index, count)
                        .aria_label(title)
                        .aria_description(detail.clone())
                        .on_click(cx.listener(move |this, _: &gpui::ClickEvent, window, cx| {
                            if let Some(setup) = this.code.as_mut() {
                                setup.selected = index;
                            }
                            this.code_activate(window, cx);
                        }))
                        .child(row_icon(t, store, &glyph, cx))
                        .child(texts(t, title.to_owned(), detail, warn))
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(10.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if selected {
                                    hsla(t.color.text_body)
                                } else {
                                    hsla(t.color.text_secondary)
                                })
                                .child(row_action(row)),
                        )
                        .into_any_element()
                })
                .collect();
            div()
                .id("code-setup-rows")
                .role(Role::ListBox)
                .aria_label("Code workspace apps")
                .p(px(8.))
                .flex()
                .flex_col()
                .gap(px(2.))
                .children(rows)
                .into_any_element()
        }
    };

    let footer = div()
        .h(px(36.))
        .px(px(16.))
        .flex()
        .items_center()
        .gap(px(16.))
        .border_t_1()
        .border_color(hsla(t.color.divider))
        .child(hint(t, "↑↓", "Move"))
        .child(hint(t, "Enter", if setup.picker.is_some() { "Choose" } else { "Select" }))
        .child(hint(t, "Esc", if setup.picker.is_some() { "Back to roles" } else { "Back to Quick Access" }))
        .child(div().flex_1())
        .when(setup.dirty(), |this| {
            this.child(div().text_size(px(11.)).text_color(hsla(t.color.warn)).child("Unsaved"))
        });

    vec![header.into_any_element(), preview(setup, t).into_any_element(), list, footer.into_any_element()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(value: &str, name: &str) -> Pick {
        Pick { value: value.into(), name: name.into(), glyph: Glyph::Static(glyph::CODE) }
    }

    fn setup() -> CodeSetup {
        let mut setup = CodeSetup::new(
            [String::new(), String::new(), "Claude_x!Claude".into()],
            [
                Some((r"C:\Code\Code.exe".into(), "Visual Studio Code".into())),
                Some((r"C:\Firefox\firefox.exe".into(), "Firefox".into())),
                None,
            ],
            vec![
                pick("Claude_x!Claude", "Claude"),
                pick(r"C:\Code\Code.exe", "Visual Studio Code"),
                pick(r"C:\Zed\zed.exe", "Zed"),
            ],
        );
        setup.choices = [Choice::Default, Choice::Default, Choice::App("Claude".into())];
        setup
    }

    #[test]
    fn choosing_an_app_changes_only_the_draft_and_returns_to_its_role() {
        let mut setup = setup();
        assert_eq!(setup.key("enter", None, false), Outcome::Nothing, "opens the app list for the editor");
        assert_eq!(setup.picks()[0].name, "Default (Visual Studio Code)");
        assert_eq!(setup.key("z", Some("z"), false), Outcome::Nothing);
        assert_eq!(setup.picks().iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Zed"]);
        assert_eq!(setup.key("enter", None, false), Outcome::Changed);
        assert_eq!(setup.draft[0], r"C:\Zed\zed.exe");
        assert!(setup.dirty());
        assert_eq!(setup.saved[0], "", "nothing is saved until Save");
        assert!(setup.picker.is_none());
        assert_eq!(setup.row(), Row::Role(0), "focus is back on the role it changed");
    }

    #[test]
    fn a_saved_app_past_the_list_limit_is_still_listed_and_preselected() {
        let mut apps: Vec<Pick> = (0..PICK_LIMIT).map(|i| pick(&format!(r"C:\A\{i}.exe"), &format!("A{i}"))).collect();
        apps.push(pick(r"C:\Zed\zed.exe", "Zed"));
        let mut setup =
            CodeSetup::new([r"C:\Zed\zed.exe".into(), String::new(), String::new()], [None, None, None], apps);
        setup.key("enter", None, false);
        assert_eq!(setup.picks()[setup.picker.as_ref().unwrap().selected].name, "Zed");
        setup.key("enter", None, false);
        assert_eq!(setup.draft[0], r"C:\Zed\zed.exe");
        assert!(!setup.dirty());
    }

    #[test]
    fn a_saved_path_start_does_not_list_is_kept_when_reopened() {
        let old = r"C:\Zed\0.150\zed.exe";
        let mut setup = CodeSetup::new(
            [old.into(), String::new(), String::new()],
            [None, None, None],
            vec![pick(r"C:\Zed\0.151\zed.exe", "Zed")],
        );
        setup.choices = [Choice::App("Zed".into()), Choice::Default, Choice::Default];
        setup.key("enter", None, false);
        let picks = setup.picks();
        let selected = &picks[setup.picker.as_ref().unwrap().selected];
        assert_eq!((selected.value.as_str(), selected.name.as_str()), (old, "Zed"));
        setup.key("enter", None, false);
        assert_eq!(setup.draft[0], old, "Enter keeps the saved choice");
        assert!(!setup.dirty());
    }

    #[test]
    fn refreshing_apps_keeps_the_highlight_on_the_same_app() {
        let mut setup = setup();
        setup.key("enter", None, false);
        setup.key("z", Some("z"), false);
        assert_eq!(setup.picks()[setup.picker.as_ref().unwrap().selected].name, "Zed");
        setup.set_apps(vec![pick(r"C:\Atom\atom.exe", "Zeta"), pick(r"C:\Zed\zed.exe", "Zed")], setup.defaults.clone());
        assert_eq!(setup.picks()[setup.picker.as_ref().unwrap().selected].name, "Zed");
        setup.set_apps(vec![pick(r"C:\Atom\atom.exe", "Zeta")], setup.defaults.clone());
        assert_eq!(setup.picker.as_ref().unwrap().selected, 0, "a vanished app moves the highlight to a real row");
    }

    #[test]
    fn escape_leaves_the_app_list_first_then_the_page() {
        let mut setup = setup();
        setup.key("down", None, false);
        setup.key("down", None, false);
        setup.key("enter", None, false);
        assert_eq!(setup.picker.as_ref().map(|p| p.selected), Some(1), "the current choice is highlighted");
        assert!(setup.back(), "Escape closes the list");
        assert_eq!(setup.row(), Row::Role(2));
        assert!(!setup.back(), "a second Escape is the palette's");
        assert_eq!(setup.draft, setup.saved);
    }

    #[test]
    fn save_open_and_reset_are_separate_rows() {
        let mut setup = setup();
        setup.key("end", None, false);
        assert_eq!(setup.row(), Row::Reset);
        assert_eq!(setup.activate(), Outcome::Changed);
        assert_eq!(setup.draft, [String::new(), String::new(), String::new()]);
        assert_eq!(setup.activate(), Outcome::Nothing, "already the defaults");
        setup.key("up", None, false);
        assert_eq!(setup.row(), Row::Open);
        assert_eq!(setup.activate(), Outcome::Open);
        setup.key("tab", None, true);
        assert_eq!(setup.row(), Row::Save);
        assert_eq!(setup.key("space", None, false), Outcome::Save);
    }

    #[test]
    fn a_missing_app_keeps_its_name_and_a_role_with_nothing_found_says_so() {
        let mut setup = setup();
        setup.choices[2] = Choice::Missing("Claude".into());
        assert_eq!(row_detail(&setup, Row::Role(2)), "Claude is not installed: choose another");
        setup.choices[2] = Choice::Default;
        assert_eq!(row_detail(&setup, Row::Role(2)), "No app found: choose one");
        assert_eq!(row_detail(&setup, Row::Role(1)), "Firefox (default), top right");
    }
}
