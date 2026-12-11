//! Plugin widgets in the top bar: the `dynamic_bar` surface (a running Focus session's time, say), drawn from the
//! declarative node trees plugins return through Helios Core. Compact, as the hub draws the same surface: a row of
//! icons, text, progress and buttons; a button runs its action and the widget is asked again.
//!
//! Core asks to be rendered no more often than a widget's `refresh_after_ms`; without widgets (or without Core) the
//! bar looks again every [`IDLE`], which costs one failed pipe open while the hub is closed.

use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, Render,
    Role, SharedString, StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};
use helios_ipc::{Emphasis, NodeKind, Widget};

use super::widgets::tooltip;
use crate::plugins::{self, PluginWidget};
use crate::store::Store;
use crate::theme::{ThemeGlobal, glyph, hsla, icon, theme};

/// How often the bar looks for widgets while none show.
const IDLE: Duration = Duration::from_secs(20);
/// The fastest the bar redraws a widget, whatever it asks for.
const FASTEST: Duration = Duration::from_secs(1);

pub struct PluginBar {
    _store: Entity<Store>,
    widgets: Vec<PluginWidget>,
    /// Bumped on every read, so a timer from an older read does not start a second loop.
    generation: u64,
    _subscriptions: Vec<Subscription>,
}

impl PluginBar {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify())];
        let mut this = Self { _store: store, widgets: Vec::new(), generation: 0, _subscriptions: subscriptions };
        this.read(cx);
        this
    }

    /// Asks Core for the widgets now, then again when the soonest one wants (or after [`IDLE`]).
    fn read(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        let read = cx.background_spawn(async { plugins::widgets("dynamic_bar") });
        cx.spawn(async move |this, cx| {
            let widgets = read.await;
            let wait = widgets
                .iter()
                .filter_map(|w| w.widget.refresh_after_ms)
                .min()
                .map(|ms| Duration::from_millis(u64::from(ms)).max(FASTEST))
                .unwrap_or(IDLE);
            let alive = this
                .update(cx, |this, cx| {
                    if this.generation != generation {
                        return false;
                    }
                    if this.widgets != widgets {
                        this.widgets = widgets;
                        cx.notify();
                    }
                    true
                })
                .unwrap_or(false);
            if !alive {
                return;
            }
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.read(cx);
                }
            });
        })
        .detach();
    }

    fn run(&mut self, plugin: String, action: String, cx: &mut Context<Self>) {
        let run = cx.background_spawn(async move { plugins::invoke(&plugin, &action) });
        cx.spawn(async move |this, cx| {
            if let Err(error) = run.await {
                eprintln!("helios-gpui-shell: plugin action failed: {error}");
            }
            let _ = this.update(cx, |this, cx| this.read(cx));
        })
        .detach();
    }
}

/// Our glyph for a plugin's icon name (the SDK's names), if we have one.
fn plugin_glyph(name: &str) -> Option<&'static str> {
    Some(match name {
        "Timer" | "Clock" => glyph::GAUGE,
        "Play" | "Resume" => glyph::PLAY,
        "Pause" => glyph::PAUSE,
        "Stop" | "Close" | "Cancel" => glyph::CLOSE,
        "Refresh" | "Repeat" => glyph::NEXT,
        "Check" | "Done" => glyph::CHECK,
        "Music" => glyph::MUSIC,
        "Bell" | "Notification" => glyph::BELL,
        "Settings" => glyph::SETTINGS,
        _ => return None,
    })
}

impl Render for PluginBar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let entity = cx.entity();
        let views = self.widgets.iter().enumerate().map(|(index, plugin)| {
            let children = children_of(&plugin.widget);
            div()
                .id(SharedString::from(format!("plugin-bar-{index}")))
                .role(Role::Group)
                .aria_label(plugin.widget.title.clone())
                .h(px(26.))
                .px(px(10.))
                .flex()
                .items_center()
                .rounded_full()
                .bg(gpui::white().opacity(0.05))
                .border_1()
                .border_color(hsla(t.color.hairline))
                .child(node(&t, &plugin.widget, 0, &children, &plugin.plugin, &entity))
        });
        div().flex().items_center().gap(px(6.)).children(views)
    }
}

/// Each node's children, by index (a node's parent is always an earlier node; `validate` checked it).
fn children_of(widget: &Widget) -> Vec<Vec<usize>> {
    let mut children = vec![Vec::new(); widget.nodes.len()];
    for (index, node) in widget.nodes.iter().enumerate() {
        if let Some(parent) = node.parent {
            children[parent as usize].push(index);
        }
    }
    children
}

fn node(
    t: &helios_theme::Theme,
    widget: &Widget,
    index: usize,
    children: &[Vec<usize>],
    plugin: &str,
    entity: &Entity<PluginBar>,
) -> AnyElement {
    let item = &widget.nodes[index];
    let color = match item.emphasis {
        Emphasis::Normal => hsla(t.color.text_body),
        Emphasis::Muted => hsla(t.color.text_secondary),
        Emphasis::Strong => hsla(t.color.text_primary),
        Emphasis::Accent => hsla(t.color.accent_bright),
    };
    let text = item.text.clone().unwrap_or_default();
    match item.kind {
        NodeKind::Column | NodeKind::Row | NodeKind::List | NodeKind::Card | NodeKind::Expander => div()
            .flex()
            .items_center()
            .gap(px(8.))
            .children(children[index].iter().map(|&child| node(t, widget, child, children, plugin, entity)))
            .into_any_element(),
        NodeKind::Text => div()
            .max_w(px(180.))
            .truncate()
            .text_size(px(t.type_scale.label))
            .when(item.emphasis == Emphasis::Strong, |text| text.font_weight(FontWeight::SEMIBOLD))
            .text_color(color)
            .child(text)
            .into_any_element(),
        NodeKind::Notification => div()
            .px(px(8.))
            .rounded_full()
            .border_1()
            .border_color(hsla(t.color.accent_bright))
            .text_size(px(11.))
            .text_color(hsla(t.color.accent_bright))
            .child(text)
            .into_any_element(),
        NodeKind::Icon => match item.icon.as_deref().and_then(plugin_glyph) {
            Some(glyph) => icon(glyph, 13., color).into_any_element(),
            None => div().into_any_element(),
        },
        NodeKind::Progress | NodeKind::Slider => {
            let value = item.value.unwrap_or(0.).clamp(0., 1.) as f32;
            div()
                .w(px(56.))
                .h(px(4.))
                .rounded_full()
                .bg(gpui::white().opacity(0.12))
                .child(div().h_full().w(px(56. * value)).rounded_full().bg(hsla(t.color.accent_bright)))
                .into_any_element()
        }
        NodeKind::Button => {
            let glyph = item.icon.as_deref().and_then(plugin_glyph);
            let label: SharedString =
                if text.is_empty() { item.action.clone().unwrap_or_default() } else { text }.into();
            let action = item.action.clone();
            let plugin = plugin.to_string();
            let entity = entity.clone();
            div()
                .id(SharedString::from(format!("plugin-action-{index}")))
                .role(Role::Button)
                .aria_label(label.clone())
                .tab_index(0)
                .size(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .cursor_pointer()
                .hover(|s| s.bg(gpui::white().opacity(0.1)))
                .tooltip(tooltip(label.clone()))
                .map(|button| match glyph {
                    Some(glyph) => button.child(icon(glyph, 12., color)),
                    None => button.w_auto().px(px(6.)).text_size(px(11.)).text_color(color).child(label.clone()),
                })
                .when_some(action, |button, action| {
                    button.on_click(move |_, _, cx| {
                        let (plugin, action) = (plugin.clone(), action.clone());
                        entity.update(cx, |this, cx| this.run(plugin, action, cx));
                    })
                })
                .into_any_element()
        }
    }
}
