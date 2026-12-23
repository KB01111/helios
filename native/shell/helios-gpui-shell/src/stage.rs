//! Logical desktop layout. Display keys follow the Windows display device name via GPUI.
use crate::widget_grid::WidgetLayout;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Edge {
    #[default]
    Top,
    Right,
    Bottom,
    Left,
}
impl Edge {
    /// Rotate screen pixels into the bottom-edge hit tester's frame.
    pub fn bottom_coordinates(self, x: i32, y: i32, w: i32, h: i32) -> (i32, i32, i32, i32) {
        match self {
            Self::Bottom => (x, y, w, h),
            Self::Top => (x, h - 1 - y, w, h),
            Self::Left => (y, w - 1 - x, h, w),
            Self::Right => (y, x, h, w),
        }
    }

    pub fn vertical(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Bar {
    #[default]
    Orpheus,
    Islands,
    Sumi,
    Kairos,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Dock {
    #[default]
    Islands,
    Flush,
    Engawa,
}

pub trait Surface: Copy + 'static {
    const STYLES: &'static [Self];
    fn thickness(self, m: &helios_theme::Metrics, edge: Edge) -> f32;
}
impl Surface for Bar {
    const STYLES: &'static [Self] = &[Self::Orpheus, Self::Islands, Self::Sumi, Self::Kairos];
    fn thickness(self, m: &helios_theme::Metrics, edge: Edge) -> f32 {
        if edge.vertical() { 56. } else { m.top_bar_height }
    }
}
impl Surface for Dock {
    const STYLES: &'static [Self] = &[Self::Islands, Self::Flush, Self::Engawa];
    fn thickness(self, m: &helios_theme::Metrics, _: Edge) -> f32 {
        m.dock_height + self.gap(m)
    }
}
impl Dock {
    pub fn gap(self, m: &helios_theme::Metrics) -> f32 {
        if self == Self::Islands { m.dock_bottom_margin } else { 0. }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Layout {
    pub bar: Bar,
    pub dock: Dock,
    pub bar_edge: Edge,
    pub dock_edge: Edge,
    pub margin: u8,
}
impl Default for Layout {
    fn default() -> Self {
        Self { bar: Bar::default(), dock: Dock::default(), bar_edge: Edge::Top, dock_edge: Edge::Bottom, margin: 0 }
    }
}
#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Stage {
    pub shared: Layout,
    overrides: BTreeMap<String, (Layout, WidgetLayout)>,
}
#[derive(Clone, Copy)]
pub enum Change {
    Bar(Bar),
    Dock(Dock),
    BarEdge(Edge),
    DockEdge(Edge),
    Margin(u8),
    Override,
}
impl Stage {
    pub fn layout(&self, id: &str) -> Layout {
        self.overrides.get(id).map_or(self.shared, |p| p.0)
    }
    pub fn widgets(&self, id: &str) -> Option<&WidgetLayout> {
        self.overrides.get(id).map(|p| &p.1)
    }
    pub fn widgets_mut(&mut self, id: &str) -> Option<&mut WidgetLayout> {
        self.overrides.get_mut(id).map(|p| &mut p.1)
    }
    pub fn sanitize(&mut self) {
        self.shared.margin = self.shared.margin.min(48);
        for (layout, widgets) in self.overrides.values_mut() {
            layout.margin = layout.margin.min(48);
            *widgets = std::mem::take(widgets).sanitized();
        }
    }
    pub fn apply(&mut self, id: &str, change: Change, widgets: &WidgetLayout) {
        if matches!(change, Change::Override) {
            if self.overrides.remove(id).is_none() {
                self.overrides.insert(id.to_owned(), (self.shared, widgets.clone()));
            }
            return;
        }
        let l = self.overrides.get_mut(id).map_or(&mut self.shared, |p| &mut p.0);
        match change {
            Change::Bar(v) => l.bar = v,
            Change::Dock(v) => l.dock = v,
            Change::BarEdge(v) => l.bar_edge = v,
            Change::DockEdge(v) => l.dock_edge = v,
            Change::Margin(v) => l.margin = v.min(48),
            Change::Override => unreachable!(),
        }
    }
}
#[derive(Default, Debug, Clone, Copy)]
pub struct Insets {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}
impl Insets {
    pub fn edge(&mut self, e: Edge) -> &mut f32 {
        match e {
            Edge::Top => &mut self.top,
            Edge::Bottom => &mut self.bottom,
            Edge::Left => &mut self.left,
            Edge::Right => &mut self.right,
        }
    }
}
impl Layout {
    pub fn bounds(self, m: &helios_theme::Metrics) -> (Insets, Insets) {
        let mut bar = Insets::default();
        *bar.edge(self.bar_edge) = self.bar.thickness(m, self.bar_edge);
        let mut body = bar;
        *body.edge(self.dock_edge) +=
            self.dock.thickness(m, self.dock_edge) + (m.dock_reserve() - m.dock_height - m.dock_bottom_margin).max(0.);
        (bar, body)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_pair_of_edges_reserves_both_surfaces() {
        let m = helios_theme::Theme::default().metrics;
        let edges = [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right];
        for bar_edge in edges {
            for dock_edge in edges {
                for &dock in Dock::STYLES {
                    let layout = Layout { bar_edge, dock_edge, dock, ..Default::default() };
                    let (mut bar, mut body) = layout.bounds(&m);
                    let depth = layout.bar.thickness(&m, bar_edge);
                    assert_eq!(*bar.edge(bar_edge), depth);
                    assert_eq!(
                        *body.edge(dock_edge),
                        dock.thickness(&m, dock_edge)
                            + m.dock_clearance
                            + if dock_edge == bar_edge { depth } else { 0. }
                    );
                }
            }
        }
    }
    #[test]
    fn reveal_excludes_neighboring_displays() {
        for (edge, x, y, dx, dy) in [
            (Edge::Left, 0, 500, -1, 0),
            (Edge::Right, 1919, 500, 1, 0),
            (Edge::Top, 500, 0, 0, -1),
            (Edge::Bottom, 500, 1079, 0, 1),
        ] {
            let touched = |x, y| {
                let (x, y, w, h) = edge.bottom_coordinates(x, y, 1920, 1080);
                crate::edge::bottom_touch(x, y, w, h)
            };
            assert!(touched(x, y));
            assert!(!touched(x + dx, y + dy));
        }
    }
    #[test]
    fn override_round_trip_and_rejoin() {
        let mut s = Stage::default();
        let w = WidgetLayout::calm();
        s.apply("a", Change::Override, &w);
        s.apply("a", Change::Bar(Bar::Kairos), &w);
        s.apply("b", Change::Margin(24), &w);
        let mut s: Stage = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(s.layout("a").bar, Bar::Kairos);
        assert_eq!(s.layout("a").margin, 0);
        assert_eq!(s.widgets("a"), Some(&w));
        s.apply("a", Change::Override, &w);
        assert_eq!(s.layout("a"), s.layout("b"));
        assert!(s.widgets("a").is_none());
    }
}
