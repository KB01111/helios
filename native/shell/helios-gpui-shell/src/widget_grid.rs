//! The desktop widget grid: which widgets sit where, at what footprint. Pure rules, no drawing, so they are tested
//! here and the canvas view only lays out what [`WidgetLayout::arrange`] returns.
//!
//! A widget is small (1×1 cell), medium (2×1) or large (2×2). Positions are remembered in `shell-state.json`. The
//! canvas has as many columns and rows as fit the screen; a widget whose remembered spot no longer fits (a smaller
//! screen, a higher scale) flows to the first free spot, and one that finds no room is left out rather than clipped.

use serde::{Deserialize, Serialize};

/// Every widget the desktop offers. Each appears at most once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WidgetKind {
    /// The time and date.
    Clock,
    /// The active mode (Work, Play, Games), switchable in place.
    Workspace,
    /// Lock, display off, sound and network.
    Power,
    /// CPU and memory, live.
    Telemetry,
    /// Good night: the sleep left and the wake time.
    Night,
    /// Pinned project folders with their git branches.
    Projects,
    /// A matrix of pinned apps.
    QuickLaunch,
    /// Now playing: whatever reports to Windows' media controls, washed in its cover art.
    Media,
}

impl WidgetKind {
    pub const ALL: [WidgetKind; 8] = [
        WidgetKind::Clock,
        WidgetKind::Workspace,
        WidgetKind::Power,
        WidgetKind::Telemetry,
        WidgetKind::Night,
        WidgetKind::Projects,
        WidgetKind::QuickLaunch,
        WidgetKind::Media,
    ];

    pub fn title(self) -> &'static str {
        match self {
            WidgetKind::Clock => "Clock",
            WidgetKind::Workspace => "Mode",
            WidgetKind::Power => "Quick controls",
            WidgetKind::Telemetry => "System",
            WidgetKind::Night => "Good night",
            WidgetKind::Projects => "Projects",
            WidgetKind::QuickLaunch => "Quick launch",
            WidgetKind::Media => "Now playing",
        }
    }

    /// The footprints this widget can take, smallest first. Every widget supports its default.
    pub fn footprints(self) -> &'static [Footprint] {
        match self {
            WidgetKind::Clock => &[Footprint::Small, Footprint::Medium],
            WidgetKind::Workspace | WidgetKind::Power => &[Footprint::Small],
            WidgetKind::Telemetry | WidgetKind::Night | WidgetKind::Media => &[Footprint::Medium, Footprint::Large],
            WidgetKind::Projects | WidgetKind::QuickLaunch => &[Footprint::Medium, Footprint::Large],
        }
    }

    pub fn default_footprint(self) -> Footprint {
        match self {
            WidgetKind::Clock | WidgetKind::Workspace | WidgetKind::Power => Footprint::Small,
            WidgetKind::Telemetry | WidgetKind::Night | WidgetKind::Media | WidgetKind::Projects => Footprint::Medium,
            WidgetKind::QuickLaunch => Footprint::Large,
        }
    }

    pub fn supports(self, size: Footprint) -> bool {
        self.footprints().contains(&size)
    }
}

/// A widget's size on the grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Footprint {
    /// 1×1: one glanceable value or control.
    Small,
    /// 2×1: a readout and two or three direct controls.
    Medium,
    /// 2×2: a small workspace app.
    Large,
}

impl Footprint {
    /// Columns and rows the footprint spans.
    pub fn span(self) -> (u8, u8) {
        match self {
            Footprint::Small => (1, 1),
            Footprint::Medium => (2, 1),
            Footprint::Large => (2, 2),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Footprint::Small => "Small",
            Footprint::Medium => "Medium",
            Footprint::Large => "Large",
        }
    }

    /// The footprint's size in logical pixels for a grid of `cell` px cells with `gap` px between them.
    pub fn pixels(self, cell: f32, gap: f32) -> (f32, f32) {
        let (columns, rows) = self.span();
        let along = |n: u8| f32::from(n) * cell + f32::from(n.saturating_sub(1)) * gap;
        (along(columns), along(rows))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlacedWidget {
    pub kind: WidgetKind,
    pub size: Footprint,
    pub column: u8,
    pub row: u8,
    /// Pinned widgets stay where they are: dragging them does nothing until they are unpinned.
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub hidden: bool,
}

/// Where a widget is drawn on the current canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slot {
    pub kind: WidgetKind,
    pub size: Footprint,
    pub column: u8,
    pub row: u8,
    pub pinned: bool,
}

impl Slot {
    fn rect(&self) -> Rect {
        Rect::new(self.column, self.row, self.size)
    }
}

/// Which high-frequency cards actually have a live body on the canvas.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LiveWidgets {
    pub vitals: bool,
    pub media: bool,
}

impl LiveWidgets {
    pub fn from_slots(slots: &[Slot], collapsed: bool, editing: bool) -> Self {
        if collapsed || editing {
            return Self::default();
        }
        Self {
            vitals: slots.iter().any(|slot| slot.kind == WidgetKind::Telemetry),
            media: slots.iter().any(|slot| slot.kind == WidgetKind::Media),
        }
    }

    /// Layout events may stop currently mounted cards; only rendering can mount new ones.
    pub fn retain(self, allowed: Self) -> Self {
        Self { vitals: self.vitals && allowed.vitals, media: self.media && allowed.media }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rect {
    column: u8,
    row: u8,
    columns: u8,
    rows: u8,
}

impl Rect {
    fn new(column: u8, row: u8, size: Footprint) -> Self {
        let (columns, rows) = size.span();
        Self { column, row, columns, rows }
    }

    fn inside(&self, columns: u8, rows: u8) -> bool {
        u16::from(self.column) + u16::from(self.columns) <= u16::from(columns)
            && u16::from(self.row) + u16::from(self.rows) <= u16::from(rows)
    }

    fn overlaps(&self, other: &Rect) -> bool {
        let end = |start: u8, length: u8| u16::from(start) + u16::from(length);
        u16::from(self.column) < end(other.column, other.columns)
            && u16::from(other.column) < end(self.column, self.columns)
            && u16::from(self.row) < end(other.row, other.rows)
            && u16::from(other.row) < end(self.row, self.rows)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WidgetLayout {
    /// Absent in older files. Only an untouched stock layout opts in during migration.
    #[serde(default)]
    automatic: Option<bool>,
    /// An explicit edit can produce stock values when it undoes a temporary desktop override.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    customized: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    calm_base: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    projected: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    desktop_overrides: Vec<WidgetKind>,
    pub widgets: Vec<PlacedWidget>,
}

impl Default for WidgetLayout {
    /// Keep the original layout for legacy deserialization and stock-layout detection in sanitized().
    fn default() -> Self {
        let place = |kind: WidgetKind, column, row, hidden| PlacedWidget {
            kind,
            size: kind.default_footprint(),
            column,
            row,
            pinned: false,
            hidden,
        };
        Self {
            automatic: Some(true),
            customized: false,
            calm_base: false,
            projected: false,
            desktop_overrides: Vec::new(),
            widgets: vec![
                place(WidgetKind::Clock, 0, 0, false),
                place(WidgetKind::Workspace, 1, 0, false),
                place(WidgetKind::Power, 2, 0, false),
                place(WidgetKind::Telemetry, 0, 1, false),
                place(WidgetKind::Projects, 0, 2, false),
                place(WidgetKind::Media, 0, 3, false),
                place(WidgetKind::Night, 0, 5, true),
                place(WidgetKind::QuickLaunch, 0, 6, true),
            ],
        }
    }
}

impl WidgetLayout {
    /// Only for a new profile. Keep every other widget available in Edit.
    pub fn calm() -> Self {
        let mut layout = Self::default();
        for widget in &mut layout.widgets {
            widget.hidden = !matches!(widget.kind, WidgetKind::Projects | WidgetKind::Telemetry);
            if widget.kind == WidgetKind::Projects {
                widget.row = 0;
            }
        }
        layout
    }

    /// Project stock layouts without writing transient island availability to disk.
    /// User-edited layouts (including per-display overrides) retain their choices.
    pub fn desktop(&self, island: bool, work: bool) -> Self {
        if !island || (!self.projected && self.desktop_overrides.is_empty() && !self.is_stock()) {
            return self.clone();
        }
        let mut layout = Self::calm();
        if !work {
            for w in &mut layout.widgets {
                w.hidden = w.kind != WidgetKind::QuickLaunch;
                if !w.hidden {
                    w.row = 0;
                    w.size = Footprint::Medium;
                }
            }
        }
        layout.automatic = self.automatic;
        for &kind in &self.desktop_overrides {
            if let (Some(saved), Some(slot)) = (self.get(kind), layout.get_mut(kind)) {
                *slot = *saved;
            }
        }
        layout
    }

    /// Suppress island-owned surfaces only in the rendered view. Edits use the full saved layout.
    pub fn visible_desktop(&self, island: bool, work: bool, editing: bool) -> Self {
        let mut layout = self.desktop(island, work);
        if island && !editing {
            for widget in &mut layout.widgets {
                if matches!(widget.kind, WidgetKind::Clock | WidgetKind::Media) {
                    widget.hidden = true;
                }
            }
        }
        layout
    }

    fn is_stock(&self) -> bool {
        *self == Self::default() || *self == Self::calm()
    }

    /// Edit the visible canvas but only save the fields changed by the edit.
    pub fn edit_desktop(
        &mut self,
        island: bool,
        work: bool,
        (columns, rows): (u8, u8),
        moving: Option<WidgetKind>,
        edit: impl FnOnce(&mut Self, u8, u8) -> bool,
    ) -> bool {
        let before = self.desktop(island, work);
        let mut after = before.clone();
        if !edit(&mut after, columns, rows) {
            return false;
        }
        if !self.projected && self.desktop_overrides.is_empty() {
            if !island || !self.is_stock() {
                *self = after;
                return true;
            }
            self.calm_base = *self == Self::calm();
        }
        let base = if self.calm_base { Self::calm() } else { Self::default() };
        let stock = base.desktop(island, work);
        self.automatic = after.automatic;
        for saved in &mut self.widgets {
            let kind = saved.kind;
            let (Some(old), Some(new)) = (before.get(kind), after.get(kind)) else { continue };
            if old == new && moving != Some(kind) {
                continue;
            }
            if stock.get(kind).is_some_and(|slot| slot == new || (slot.hidden && new.hidden)) {
                self.desktop_overrides.retain(|&other| other != kind);
                *saved = *base.get(kind).unwrap();
            } else {
                if !self.desktop_overrides.contains(&kind) {
                    self.desktop_overrides.push(kind);
                }
                *saved = *new;
            }
        }
        self.customized = !self.desktop_overrides.is_empty();
        // Manual placement chosen during projection differs from a pre-existing manual layout.
        self.projected = !self.automatic();
        self.calm_base &= self.customized || self.projected;
        true
    }

    /// Repairs a layout read from disk: one entry per kind, supported footprints only, and every kind present
    /// (new kinds from a newer Helios arrive hidden, so an update never rearranges someone's desktop).
    pub fn sanitized(mut self) -> Self {
        if self.automatic.is_none() {
            let mut stock = Self::default();
            // A stock file from before Media joined the defaults was sanitized with Media added hidden, at the end.
            let unplaced_media = |layout: &Self| {
                let mut layout = layout.clone();
                let position = layout.widgets.iter().position(|widget| widget.kind == WidgetKind::Media).unwrap();
                let mut media = layout.widgets.remove(position);
                (media.hidden, media.column, media.row) = (true, 0, u8::MAX);
                layout.widgets.push(media);
                layout
            };
            let mut matches = vec![stock.clone(), unplaced_media(&stock)];
            stock.get_mut(WidgetKind::Projects).unwrap().size = Footprint::Large;
            stock.get_mut(WidgetKind::Media).unwrap().row = 4;
            matches.extend([stock.clone(), unplaced_media(&stock)]);
            self.automatic = Some(matches.iter().any(|layout| self.widgets == layout.widgets));
        }
        let mut seen = std::collections::BTreeSet::new();
        self.widgets.retain(|widget| seen.insert(widget.kind));
        for widget in &mut self.widgets {
            if !widget.kind.supports(widget.size) {
                widget.size = widget.kind.default_footprint();
            }
        }
        for kind in WidgetKind::ALL {
            if !seen.contains(&kind) {
                self.widgets.push(PlacedWidget {
                    kind,
                    size: kind.default_footprint(),
                    column: 0,
                    row: u8::MAX,
                    pinned: false,
                    hidden: true,
                });
            }
        }
        self
    }

    pub fn get(&self, kind: WidgetKind) -> Option<&PlacedWidget> {
        self.widgets.iter().find(|widget| widget.kind == kind)
    }

    fn get_mut(&mut self, kind: WidgetKind) -> Option<&mut PlacedWidget> {
        self.widgets.iter_mut().find(|widget| widget.kind == kind)
    }

    /// Hidden widgets, offered by Add widget.
    pub fn hidden(&self) -> Vec<WidgetKind> {
        self.widgets.iter().filter(|widget| widget.hidden).map(|widget| widget.kind).collect()
    }

    pub fn automatic(&self) -> bool {
        self.automatic == Some(true)
    }

    /// Keep manual coordinates intact during automatic reflow, including screen changes.
    pub fn set_automatic(&mut self, automatic: bool) -> bool {
        if self.automatic() == automatic {
            return false;
        }
        self.automatic = Some(automatic);
        true
    }

    /// Compare a few bounded packings. A single greedy pass can strand a wide card
    /// behind a row of small ones. Prefer more cards, then less distance from top right.
    fn packed(&self, columns: u8, rows: u8) -> Vec<Slot> {
        let mut order: Vec<_> = self.widgets.iter().filter(|w| !w.hidden).collect();
        let mut best = Vec::new();
        let mut best_score = (usize::MAX, usize::MAX, u32::MAX);
        for wide_first in [true, false] {
            order.sort_by_key(|w| {
                let (width, height) = w.size.span();
                let fits = Rect::new(w.column, w.row, w.size).inside(columns, rows);
                (!w.pinned, w.pinned && !fits, (width == 2) != wide_first, std::cmp::Reverse(height), w.kind)
            });
            // Try a compact three-column block too, so ultrawide desktops don't spread
            // the same six widgets into a single long strip.
            for (vertical, start) in [(true, 0), (false, 0), (false, columns.saturating_sub(3))] {
                let mut slots: Vec<Slot> = Vec::with_capacity(order.len());
                let mut distance = 0u32;
                for w in &order {
                    let free = |&(column, row): &(u8, u8)| {
                        let rect = Rect::new(column, row, w.size);
                        rect.inside(columns, rows) && slots.iter().all(|s| !s.rect().overlaps(&rect))
                    };
                    let anchor = (w.column, w.row);
                    let spot = if w.pinned && free(&anchor) {
                        Some(anchor)
                    } else if vertical {
                        (start..columns).rev().flat_map(|x| (0..rows).map(move |y| (x, y))).find(free)
                    } else {
                        (0..rows).flat_map(|y| (start..columns).rev().map(move |x| (x, y))).find(free)
                    };
                    if let Some((column, row)) = spot {
                        let (width, height) = w.size.span();
                        for x in column..column + width {
                            for y in row..row + height {
                                distance += u32::from(columns - 1 - x).pow(2) + u32::from(y).pow(2);
                            }
                        }
                        slots.push(Slot { kind: w.kind, size: w.size, column, row, pinned: w.pinned });
                    }
                }
                let missing_pins =
                    order.iter().filter(|w| w.pinned).count() - slots.iter().filter(|s| s.pinned).count();
                let score = (missing_pins, order.len() - slots.len(), distance);
                if score < best_score {
                    best_score = score;
                    best = slots;
                }
            }
        }
        best.sort_by_key(|slot| (slot.row, slot.column));
        best
    }

    /// Auto packs toward the upper right. In manual mode widgets are placed in reading order of their
    /// remembered spots; each keeps its spot when that is inside the canvas and free, otherwise it takes the first
    /// free spot in reading order, and a widget with no room left is skipped. Every slot returned is inside the
    /// canvas and no two overlap.
    pub fn arrange(&self, columns: u8, rows: u8) -> Vec<Slot> {
        if self.automatic() {
            return self.packed(columns, rows);
        }
        let mut order: Vec<&PlacedWidget> = self.widgets.iter().filter(|widget| !widget.hidden).collect();
        // Pinned widgets claim their spots first, so a moved neighbor can never push them away.
        order.sort_by_key(|widget| (!widget.pinned, widget.row, widget.column));
        let mut slots: Vec<Slot> = Vec::with_capacity(order.len());
        for widget in order {
            let wanted = Rect::new(widget.column, widget.row, widget.size);
            let spot = if wanted.inside(columns, rows) && slots.iter().all(|slot| !slot.rect().overlaps(&wanted)) {
                Some((widget.column, widget.row))
            } else {
                first_free(&slots, widget.size, columns, rows)
            };
            if let Some((column, row)) = spot {
                slots.push(Slot { kind: widget.kind, size: widget.size, column, row, pinned: widget.pinned });
            }
        }
        slots.sort_by_key(|slot| (slot.row, slot.column));
        slots
    }

    /// Remembers the current arrangement, so moving one widget never shuffles the others on the next layout.
    fn freeze(&mut self, columns: u8, rows: u8) {
        for slot in self.arrange(columns, rows) {
            if let Some(widget) = self.get_mut(slot.kind) {
                widget.column = slot.column;
                widget.row = slot.row;
            }
        }
    }

    /// Moves a widget so its top-left cell is (`column`, `row`). Refused for a pinned widget, a spot outside the
    /// canvas, or one that would overlap another widget.
    pub fn move_widget(&mut self, kind: WidgetKind, column: u8, row: u8, columns: u8, rows: u8) -> bool {
        let slots = self.arrange(columns, rows);
        let Some(current) = slots.iter().find(|slot| slot.kind == kind).copied() else { return false };
        if current.pinned || (current.column, current.row) == (column, row) {
            return false;
        }
        let wanted = Rect::new(column, row, current.size);
        if !wanted.inside(columns, rows) || slots.iter().any(|slot| slot.kind != kind && slot.rect().overlaps(&wanted))
        {
            return false;
        }
        self.freeze(columns, rows);
        self.set_automatic(false);
        let widget = self.get_mut(kind).expect("arranged widgets exist");
        widget.column = column;
        widget.row = row;
        true
    }

    /// Whether `kind` could take `size` on this canvas: where it is, or anywhere free if unpinned.
    pub fn can_resize(&self, kind: WidgetKind, size: Footprint, columns: u8, rows: u8) -> bool {
        self.resized_spot(kind, size, columns, rows).is_some()
    }

    fn resized_spot(&self, kind: WidgetKind, size: Footprint, columns: u8, rows: u8) -> Option<(u8, u8)> {
        if !kind.supports(size) {
            return None;
        }
        let slots = self.arrange(columns, rows);
        let current = slots.iter().find(|slot| slot.kind == kind)?;
        if current.size == size {
            return None;
        }
        if self.automatic() {
            let mut trial = self.clone();
            trial.get_mut(kind)?.size = size;
            let next = trial.arrange(columns, rows);
            if !preserves_drawn_slots(&slots, &next) {
                return None;
            }
            return next.iter().find(|s| s.kind == kind).map(|s| (s.column, s.row));
        }
        let others: Vec<Slot> = slots.iter().filter(|slot| slot.kind != kind).copied().collect();
        let wanted = Rect::new(current.column, current.row, size);
        if wanted.inside(columns, rows) && others.iter().all(|slot| !slot.rect().overlaps(&wanted)) {
            Some((current.column, current.row))
        } else if current.pinned {
            None
        } else {
            first_free(&others, size, columns, rows)
        }
    }

    /// Resizes a widget in place when the new footprint fits there, otherwise moves an unpinned widget to the first spot that fits.
    pub fn resize(&mut self, kind: WidgetKind, size: Footprint, columns: u8, rows: u8) -> bool {
        let Some((column, row)) = self.resized_spot(kind, size, columns, rows) else { return false };
        if self.automatic() {
            self.get_mut(kind).unwrap().size = size;
            return true;
        }
        self.freeze(columns, rows);
        let widget = self.get_mut(kind).expect("arranged widgets exist");
        widget.size = size;
        widget.column = column;
        widget.row = row;
        true
    }

    pub fn hide(&mut self, kind: WidgetKind) -> bool {
        match self.get_mut(kind) {
            Some(widget) if !widget.hidden => {
                widget.hidden = true;
                widget.pinned = false;
                true
            }
            _ => false,
        }
    }

    /// Shows a hidden widget at the first free spot for its footprint (or its smallest one when that is all that
    /// fits). Returns false when there is no room.
    pub fn show(&mut self, kind: WidgetKind, columns: u8, rows: u8) -> bool {
        if self.get(kind).is_none_or(|widget| !widget.hidden) {
            return false;
        }
        let slots = self.arrange(columns, rows);
        let preferred = self.get(kind).map(|widget| widget.size).unwrap_or(kind.default_footprint());
        let candidates = std::iter::once(preferred).chain(kind.footprints().iter().copied());
        if self.automatic() {
            for size in candidates {
                let mut trial = self.clone();
                let widget = trial.get_mut(kind).unwrap();
                widget.hidden = false;
                widget.size = size;
                let next = trial.arrange(columns, rows);
                if next.iter().any(|s| s.kind == kind) && preserves_drawn_slots(&slots, &next) {
                    *self = trial;
                    return true;
                }
            }
            return false;
        }
        let Some((size, (column, row))) =
            candidates.filter_map(|size| first_free(&slots, size, columns, rows).map(|spot| (size, spot))).next()
        else {
            return false;
        };
        self.freeze(columns, rows);
        let widget = self.get_mut(kind).expect("every kind is in a sanitized layout");
        *widget = PlacedWidget { kind, size, column, row, pinned: false, hidden: false };
        true
    }

    pub fn toggle_pinned(&mut self, kind: WidgetKind, columns: u8, rows: u8) -> bool {
        if self.get(kind).is_none_or(|widget| widget.hidden) {
            return false;
        }
        // Pin it where it is drawn now, not where it was once remembered.
        let Some(slot) = self.arrange(columns, rows).into_iter().find(|s| s.kind == kind) else {
            return false;
        };
        let widget = self.get_mut(kind).expect("checked above");
        widget.column = slot.column;
        widget.row = slot.row;
        widget.pinned = !widget.pinned;
        true
    }
}

fn preserves_drawn_slots(before: &[Slot], after: &[Slot]) -> bool {
    before.iter().all(|old| {
        after.iter().any(|new| new.kind == old.kind && (!old.pinned || (old.column, old.row) == (new.column, new.row)))
    })
}

fn first_free(slots: &[Slot], size: Footprint, columns: u8, rows: u8) -> Option<(u8, u8)> {
    (0..rows).flat_map(|row| (0..columns).map(move |column| (column, row))).find(|&(column, row)| {
        let rect = Rect::new(column, row, size);
        rect.inside(columns, rows) && slots.iter().all(|slot| !slot.rect().overlaps(&rect))
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn island_owns_stock_cards_only_while_active() {
        for layout in [WidgetLayout::default(), WidgetLayout::calm()] {
            let visible = |work| {
                layout.desktop(true, work).arrange(4, 6).into_iter().map(|s| (s.kind, s.size)).collect::<Vec<_>>()
            };
            let work = visible(true);
            assert_eq!(work.len(), 2);
            assert!(work.contains(&(WidgetKind::Projects, Footprint::Medium)));
            assert!(work.contains(&(WidgetKind::Telemetry, Footprint::Medium)));
            assert_eq!(visible(false), [(WidgetKind::QuickLaunch, Footprint::Medium)]);
            assert_eq!(layout.desktop(false, true), layout);
            let mut custom = layout;
            custom.set_automatic(false);
            assert_eq!(custom.desktop(true, false), custom);
        }
    }

    use super::*;

    #[test]
    fn island_hides_custom_clock_and_media_without_losing_their_positions() {
        let mut layout = WidgetLayout::default();
        layout.set_automatic(false);
        for kind in [WidgetKind::Clock, WidgetKind::Media] {
            assert!(layout.visible_desktop(true, true, false).get(kind).unwrap().hidden);
            assert!(!layout.visible_desktop(true, true, true).get(kind).unwrap().hidden);
        }
        assert_eq!(layout.visible_desktop(false, true, false), layout);
    }

    #[test]
    fn adding_clock_in_play_keeps_the_saved_layout_for_other_widgets() {
        let original = WidgetLayout::calm();
        let mut layout = original.clone();
        assert!(layout.edit_desktop(true, false, (4, 4), None, |l, c, r| l.show(WidgetKind::Clock, c, r)));
        assert!(!layout.get(WidgetKind::Clock).unwrap().hidden);
        let reopened: WidgetLayout = serde_json::from_str(&serde_json::to_string(&layout).unwrap()).unwrap();
        for work in [false, true] {
            let view = reopened.desktop(true, work);
            assert!(!view.get(WidgetKind::Clock).unwrap().hidden);
            assert_eq!(view.get(WidgetKind::QuickLaunch).unwrap().hidden, work);
            assert_eq!(view.get(WidgetKind::Projects).unwrap().hidden, !work);
            assert_eq!(view.get(WidgetKind::Telemetry).unwrap().hidden, !work);
        }
        for kind in WidgetKind::ALL.into_iter().filter(|&kind| kind != WidgetKind::Clock) {
            assert_eq!(layout.get(kind), original.get(kind));
        }
    }

    #[test]
    fn reverting_a_work_override_restores_play_after_restart() {
        for mut layout in [WidgetLayout::default(), WidgetLayout::calm()] {
            let original = layout.clone();
            assert!(layout.edit_desktop(true, true, (4, 6), None, |l, c, r| l.show(WidgetKind::QuickLaunch, c, r)));
            let mut layout: WidgetLayout = serde_json::from_str(&serde_json::to_string(&layout).unwrap()).unwrap();
            assert!(layout.edit_desktop(true, true, (4, 6), None, |l, _, _| l.hide(WidgetKind::QuickLaunch)));
            assert_eq!(layout, original);
            assert!(!layout.desktop(true, false).get(WidgetKind::QuickLaunch).unwrap().hidden);
        }
    }

    #[test]
    fn manual_toolbar_and_return_drag_keep_stock_projection() {
        use WidgetKind::QuickLaunch;
        for mut layout in [WidgetLayout::calm(), WidgetLayout::default()] {
            assert!(layout.edit_desktop(true, false, (4, 6), None, |l, _, _| l.set_automatic(false)));
            assert!(!layout.desktop(true, false).get(QuickLaunch).unwrap().hidden);
            for row in [3, 0] {
                assert!(layout.edit_desktop(true, false, (4, 6), Some(QuickLaunch), |l, c, r| l.move_widget(
                    QuickLaunch,
                    0,
                    row,
                    c,
                    r
                )));
            }
            let saved: WidgetLayout = serde_json::from_str(&serde_json::to_string(&layout).unwrap()).unwrap();
            assert!(saved.desktop_overrides.is_empty());
            let play = saved.desktop(true, false);
            assert!(!play.automatic());
            assert_eq!(play.arrange(4, 6).iter().map(|s| s.kind).collect::<Vec<_>>(), [QuickLaunch]);
            assert!(saved.desktop(true, true).get(QuickLaunch).unwrap().hidden);
        }
    }

    #[test]
    fn offline_island_edits_join_existing_overrides() {
        let mut layout = WidgetLayout::calm();
        assert!(layout.edit_desktop(true, true, (4, 6), None, |l, c, r| l.show(WidgetKind::Clock, c, r)));
        assert!(layout.edit_desktop(false, true, (4, 6), None, |l, _, _| l.hide(WidgetKind::Projects)));
        let work = layout.desktop(true, true);
        assert!(work.get(WidgetKind::Projects).unwrap().hidden);
        assert!(!work.get(WidgetKind::Clock).unwrap().hidden);
    }

    #[test]
    fn edits_to_projected_widgets_take_effect_on_the_saved_layout() {
        use WidgetKind::QuickLaunch;
        let mut pinned = WidgetLayout::calm();
        let projected = pinned.desktop(true, false).arrange(4, 4)[0];
        assert!(pinned.edit_desktop(true, false, (4, 4), None, |l, c, r| l.toggle_pinned(QuickLaunch, c, r)));
        assert!(pinned.arrange(4, 4).contains(&Slot { pinned: true, ..projected }));

        let mut moved = WidgetLayout::calm();
        assert!(moved.edit_desktop(true, false, (4, 4), Some(QuickLaunch), |l, c, r| {
            l.move_widget(QuickLaunch, 0, 3, c, r)
        }));
        assert!(moved.arrange(4, 4).contains(&Slot { column: 0, row: 3, ..projected }));

        let mut resized = WidgetLayout::calm();
        assert!(
            resized
                .edit_desktop(true, false, (4, 4), None, |l, c, r| { l.resize(QuickLaunch, Footprint::Large, c, r) })
        );
        assert!(resized.arrange(4, 4).iter().any(|s| s.kind == QuickLaunch && s.size == Footprint::Large));

        let mut hidden = WidgetLayout::calm();
        assert!(hidden.edit_desktop(true, false, (4, 4), None, |l, _, _| l.hide(QuickLaunch)));
        let restored: WidgetLayout = serde_json::from_str(&serde_json::to_string(&hidden).unwrap()).unwrap();
        assert!(restored.desktop(true, false).get(QuickLaunch).unwrap().hidden);
        assert!(restored.automatic());
    }

    fn manual() -> WidgetLayout {
        let mut layout = WidgetLayout::default();
        layout.set_automatic(false);
        layout
    }

    #[test]
    fn a_stock_file_from_before_media_was_a_default_still_opts_into_auto() {
        let mut older = WidgetLayout::default();
        older.widgets.retain(|widget| widget.kind != WidgetKind::Media);
        older.automatic = None;
        // An earlier build's sanitize added the missing kind hidden, at the end.
        let sanitized_once = older.clone().sanitized();
        assert_eq!(
            sanitized_once.get(WidgetKind::Media).map(|widget| (widget.hidden, widget.row)),
            Some((true, u8::MAX))
        );
        let mut saved = sanitized_once;
        saved.automatic = None;
        assert!(saved.sanitized().automatic());

        let mut edited = WidgetLayout { automatic: None, ..WidgetLayout::default() };
        edited.get_mut(WidgetKind::Clock).unwrap().column = 2;
        assert!(!edited.sanitized().automatic());
    }

    #[test]
    fn auto_packs_a_square_and_keeps_the_corner_on_resize() {
        let layout = WidgetLayout::default();
        for (columns, rows) in [(2, 5), (3, 3), (3, 6), (4, 4), (8, 8)] {
            let slots = layout.arrange(columns, rows);
            assert_valid(&slots, columns, rows);
            assert_eq!(slots.len(), 6);
            assert!(slots.iter().any(|s| s.row == 0 && s.column + s.size.span().0 == columns));
            if columns >= 3 {
                assert!(slots.iter().all(|s| s.row < 3 && s.column >= columns - 3));
            }
        }
    }

    #[test]
    fn auto_preserves_manual_positions_and_drag_switches_to_manual() {
        let mut layout = WidgetLayout::default();
        assert!(layout.move_widget(WidgetKind::Clock, 0, 4, 3, 5));
        assert!(!layout.automatic());
        let positions = layout.arrange(3, 5);
        assert!(layout.set_automatic(true));
        assert_ne!(layout.arrange(3, 5), positions);
        assert!(layout.set_automatic(false));
        assert_eq!(layout.arrange(3, 5), positions);
        layout.automatic = None;
        assert!(!layout.sanitized().automatic());
    }

    #[test]
    fn legacy_defaults_pack_but_custom_placements_stay_manual() {
        let mut old = WidgetLayout::default();
        old.get_mut(WidgetKind::Projects).unwrap().size = Footprint::Large;
        old.get_mut(WidgetKind::Media).unwrap().row = 4;
        let mut json = serde_json::to_value(&old).unwrap();
        json.as_object_mut().unwrap().remove("automatic");
        let load = |value| serde_json::from_value::<WidgetLayout>(value).unwrap().sanitized();
        assert!(load(json.clone()).automatic());
        json["widgets"][0]["row"] = 6.into();
        let custom = load(json);
        assert!(!custom.automatic());
        assert_eq!(spot(&custom.arrange(3, 7), WidgetKind::Clock), Some((0, 6)));
    }

    #[test]
    fn auto_arrangement_is_bounded_and_stable_for_all_canvas_sizes() {
        let mut layout = WidgetLayout::default();
        for w in &mut layout.widgets {
            w.hidden = false;
        }
        for columns in 2..=8 {
            for rows in 1..=12 {
                let slots = layout.arrange(columns, rows);
                assert_valid(&slots, columns, rows);
                assert_eq!(layout.arrange(columns, rows), slots);
            }
        }
    }

    #[test]
    fn auto_respects_locks_and_reflows_after_hiding() {
        let mut layout = WidgetLayout::default();
        let kind = WidgetKind::Clock;
        let before = spot(&layout.arrange(3, 5), kind);
        assert!(layout.toggle_pinned(kind, 3, 5));
        assert!(layout.hide(WidgetKind::Workspace));
        assert_eq!(spot(&layout.arrange(3, 5), kind), before);
        assert!(layout.show(WidgetKind::Workspace, 3, 5));
        assert_eq!(spot(&layout.arrange(3, 5), kind), before);
    }

    #[test]
    fn auto_add_refuses_to_move_pins_refit_on_a_smaller_canvas() {
        let mut layout = WidgetLayout::default();
        assert!(layout.toggle_pinned(WidgetKind::Clock, 6, 4));
        assert!(layout.toggle_pinned(WidgetKind::Telemetry, 6, 4));

        let saved = layout.clone();
        let drawn = layout.arrange(3, 4);
        assert_eq!(spot(&drawn, WidgetKind::Clock), Some((0, 0)));
        assert!(!layout.show(WidgetKind::Night, 3, 4));
        assert_eq!(layout.widgets, saved.widgets);
        assert_eq!(layout.arrange(3, 4), drawn);
    }

    fn assert_valid(slots: &[Slot], columns: u8, rows: u8) {
        for (i, a) in slots.iter().enumerate() {
            assert!(a.rect().inside(columns, rows), "{a:?} is outside {columns}×{rows}");
            for b in &slots[i + 1..] {
                assert!(!a.rect().overlaps(&b.rect()), "{a:?} overlaps {b:?}");
            }
        }
    }

    fn spot(slots: &[Slot], kind: WidgetKind) -> Option<(u8, u8)> {
        slots.iter().find(|slot| slot.kind == kind).map(|slot| (slot.column, slot.row))
    }

    #[test]
    fn footprints_span_and_measure() {
        assert_eq!(Footprint::Small.span(), (1, 1));
        assert_eq!(Footprint::Medium.span(), (2, 1));
        assert_eq!(Footprint::Large.span(), (2, 2));
        assert_eq!(Footprint::Large.pixels(164., 12.), (340., 340.));
        assert_eq!(Footprint::Medium.pixels(164., 12.), (340., 164.));
        for kind in WidgetKind::ALL {
            assert!(kind.supports(kind.default_footprint()), "{kind:?}");
        }
    }

    #[test]
    fn the_manual_desktop_fits_three_columns_at_1080p() {
        let layout = manual().sanitized();
        let slots = layout.arrange(3, 5);
        assert_valid(&slots, 3, 5);
        assert_eq!(slots.len(), 6, "every visible default widget fits");
        assert_eq!(spot(&slots, WidgetKind::Clock), Some((0, 0)));
        assert_eq!(spot(&slots, WidgetKind::Projects), Some((0, 2)));
        assert_eq!(spot(&slots, WidgetKind::QuickLaunch), None, "hidden by default");
    }

    #[test]
    fn compact_default_fits_four_rows_without_hiding_media() {
        let slots = manual().arrange(3, 4);
        assert_valid(&slots, 3, 4);
        assert_eq!(slots.len(), 6);
        assert_eq!(spot(&slots, WidgetKind::Media), Some((0, 3)));
    }

    #[test]
    fn widgets_flow_instead_of_clipping_on_small_canvases() {
        let layout = manual();
        for (columns, rows) in [(2, 3), (2, 4), (3, 4), (2, 8), (4, 7), (8, 8)] {
            let slots = layout.arrange(columns, rows);
            assert_valid(&slots, columns, rows);
        }
        // Two columns: Power cannot keep column 2, so it flows to the first free cell.
        let slots = layout.arrange(2, 8);
        assert_eq!(spot(&slots, WidgetKind::Power), Some((0, 1)));
        assert_eq!(slots.len(), 6);
    }

    #[test]
    fn moves_snap_to_free_cells_only() {
        let mut layout = manual();
        // Onto the free cell beside the System strip.
        assert!(layout.move_widget(WidgetKind::Power, 2, 1, 3, 5));
        assert_eq!(spot(&layout.arrange(3, 5), WidgetKind::Power), Some((2, 1)));
        // Onto another widget, or off the canvas: refused.
        assert!(!layout.move_widget(WidgetKind::Power, 0, 0, 3, 5));
        assert!(!layout.move_widget(WidgetKind::Projects, 2, 2, 3, 5));
        assert!(!layout.move_widget(WidgetKind::Power, 3, 0, 3, 5));
    }

    #[test]
    fn pinned_widgets_hold_their_place() {
        let mut layout = manual();
        assert!(layout.toggle_pinned(WidgetKind::Power, 3, 5));
        assert!(!layout.move_widget(WidgetKind::Power, 2, 1, 3, 5));
        assert!(layout.toggle_pinned(WidgetKind::Power, 3, 5));
        assert!(layout.move_widget(WidgetKind::Power, 2, 1, 3, 5));
    }

    #[test]
    fn pinned_resize_fits_in_place_or_is_refused() {
        let mut layout = manual();
        let kind = WidgetKind::Telemetry;
        assert!(layout.toggle_pinned(kind, 3, 7));
        let before = *layout.get(kind).unwrap();
        assert!(!layout.can_resize(kind, Footprint::Large, 3, 7));
        assert!(!layout.resize(kind, Footprint::Large, 3, 7));
        assert_eq!(layout.get(kind), Some(&before));

        assert!(layout.hide(WidgetKind::Projects));
        assert!(layout.resize(kind, Footprint::Large, 3, 7));
        let resized = layout.get(kind).unwrap();
        assert_eq!((resized.column, resized.row), (before.column, before.row));
        assert!(resized.pinned);
    }

    #[test]
    fn resizing_grows_in_place_or_moves_to_room() {
        let mut layout = manual();
        // An existing desktop with a two-row Projects card must retain its old placement.
        layout.get_mut(WidgetKind::Projects).unwrap().size = Footprint::Large;
        layout.get_mut(WidgetKind::Media).unwrap().row = 4;
        // System grows into the first 2×2 hole below Now playing.
        assert!(!layout.can_resize(WidgetKind::Telemetry, Footprint::Large, 3, 6), "no 2×2 hole on six rows");
        assert!(layout.can_resize(WidgetKind::Telemetry, Footprint::Large, 3, 7));
        assert!(layout.resize(WidgetKind::Telemetry, Footprint::Large, 3, 7));
        let slots = layout.arrange(3, 7);
        assert_valid(&slots, 3, 7);
        assert_eq!(spot(&slots, WidgetKind::Telemetry), Some((0, 5)));
        assert_eq!(slots.iter().find(|s| s.kind == WidgetKind::Telemetry).unwrap().size, Footprint::Large);
        // Shrinking back fits in place.
        assert!(layout.resize(WidgetKind::Telemetry, Footprint::Medium, 3, 7));
        assert_eq!(spot(&layout.arrange(3, 7), WidgetKind::Telemetry), Some((0, 5)));
        // Unsupported footprints are refused.
        assert!(!layout.can_resize(WidgetKind::Power, Footprint::Large, 3, 7));
        assert!(!layout.resize(WidgetKind::Power, Footprint::Large, 3, 7));
    }

    #[test]
    fn hide_and_show_find_room() {
        let mut layout = manual();
        assert!(layout.hide(WidgetKind::Telemetry));
        assert!(!layout.hide(WidgetKind::Telemetry));
        assert!(layout.hidden().contains(&WidgetKind::Telemetry));
        assert!(layout.show(WidgetKind::QuickLaunch, 3, 6));
        let slots = layout.arrange(3, 6);
        assert_valid(&slots, 3, 6);
        assert!(spot(&slots, WidgetKind::QuickLaunch).is_some());
        // A full canvas has no room for another widget.
        let mut full = manual();
        assert!(!full.show(WidgetKind::QuickLaunch, 2, 2));
    }

    #[test]
    fn sanitizing_repairs_files_from_other_versions() {
        let json = r#"{ "widgets": [
            { "kind": "clock", "size": "large", "column": 0, "row": 0 },
            { "kind": "clock", "size": "small", "column": 1, "row": 0 },
            { "kind": "power", "size": "small", "column": 2, "row": 0, "pinned": true }
        ] }"#;
        let layout: WidgetLayout = serde_json::from_str(json).unwrap();
        let layout = layout.sanitized();
        assert_eq!(layout.widgets.iter().filter(|w| w.kind == WidgetKind::Clock).count(), 1);
        assert_eq!(layout.get(WidgetKind::Clock).unwrap().size, Footprint::Small, "large is not a clock size");
        assert!(layout.get(WidgetKind::Power).unwrap().pinned);
        assert_eq!(layout.widgets.len(), WidgetKind::ALL.len());
        assert!(layout.get(WidgetKind::Projects).unwrap().hidden, "kinds the file did not know arrive hidden");
        let round: WidgetLayout = serde_json::from_str(&serde_json::to_string(&layout).unwrap()).unwrap();
        assert_eq!(round, layout);
    }

    #[test]
    fn live_widget_work_follows_actual_slots_not_configured_visibility() {
        let mut layout = WidgetLayout::default();
        for kind in [WidgetKind::Telemetry, WidgetKind::Media] {
            assert!(layout.get(kind).is_some_and(|widget| !widget.hidden));
        }
        // Both manual and automatic packers leave the medium cards out of a one-column canvas.
        for automatic in [false, true] {
            layout.set_automatic(automatic);
            assert_eq!(LiveWidgets::from_slots(&layout.arrange(1, 4), false, false), LiveWidgets::default());
        }
        // A crowded two-column manual canvas also drops them even though each card would fit alone.
        layout.set_automatic(false);
        assert_eq!(LiveWidgets::from_slots(&layout.arrange(2, 1), false, false), LiveWidgets::default());
        let slots = layout.arrange(3, 5);
        let both = LiveWidgets { vitals: true, media: true };
        assert_eq!(LiveWidgets::from_slots(&slots, false, false), both);
        assert_eq!(LiveWidgets::from_slots(&slots, true, false), LiveWidgets::default());
        assert_eq!(LiveWidgets::from_slots(&slots, false, true), LiveWidgets::default());
        let island = layout.visible_desktop(true, true, false);
        assert_eq!(
            LiveWidgets::from_slots(&island.arrange(3, 5), false, false),
            LiveWidgets { vitals: true, media: false }
        );
    }

    #[test]
    fn layout_events_can_unmount_but_only_render_can_remount_live_cards() {
        let both = LiveWidgets { vitals: true, media: true };
        let vitals = LiveWidgets { vitals: true, media: false };
        let mut mounted = both;
        mounted = mounted.retain(vitals);
        assert_eq!(mounted, vitals);
        // Rapid hide/show cannot start another ticker from the layout event before render.
        mounted = mounted.retain(both);
        assert_eq!(mounted, vitals);
        mounted = mounted.retain(LiveWidgets::default());
        assert_eq!(mounted, LiveWidgets::default());
        assert_eq!(mounted.retain(both), LiveWidgets::default());
    }
}
