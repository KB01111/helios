//! Plugin widgets, drawn from the declarative node trees plugins return through Helios Core, on three surfaces:
//!
//! - **The top bar** (`dynamic_bar`): compact pills, a running Focus session's time say.
//! - **The island** (`island`): clicking a pill opens the plugin's live activity under it, larger and with its
//!   controls (Focus: pause, resume, end), as the hub's Dynamic Island does. It closes on Escape, a click outside,
//!   or when the plugin has nothing more to show.
//! - **The desktop** (`workspace`): cards above the app grid for the plugins the active workspace includes (its
//!   plugin commands, as the hub draws them).
//!
//! Buttons and sliders run their actions. Each workspace card is read after its own `refresh_after_ms` delay
//! (at most once a second), or after [`SHOWN`] if a widget asks for no refresh. Missing cards are retried after [`IDLE`].
//! The desktop surface asks nothing while the workspace has no plugins.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AccessibleAction, Anchor as Corner, Animation, AnimationExt, AnyElement, AppContext as _, Context, ElementId,
    Entity, FocusHandle, FontWeight, InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels, Point,
    Render, Role, SharedString, StatefulInteractiveElement, Styled, Subscription, Window, anchored, deferred, div,
    ease_out_quint, px,
};
use helios_ipc::{Emphasis, NodeKind, Widget};

use super::widgets::tooltip;
use crate::plugins::{self, PluginWidget};
use crate::store::{Store, StoreEvent};
use crate::theme::{ThemeGlobal, bar_theme, glyph, hsla, icon, popover_surface, widget_surface};

/// How often a surface looks for widgets while none show.
const IDLE: Duration = Duration::from_secs(20);
/// How often a shown widget that asks for no refresh (a paused timer) is read again, so a change made elsewhere (the
/// hub, Quick Access) shows soon.
const SHOWN: Duration = Duration::from_secs(5);
/// The fastest a surface redraws a widget, whatever it asks for.
const FASTEST: Duration = Duration::from_secs(1);

pub struct PluginSurface {
    panel_bounds: gpui::ScrollHandle,
    store: Entity<Store>,
    surface: &'static str,
    /// Bar pills rather than desktop cards.
    compact: bool,
    widgets: Vec<PluginWidget>,
    /// Bumped on every refresh decision, so an older timer does not start a second loop.
    generation: u64,
    workspace_due: HashMap<String, Instant>,
    workspace_reading: bool,
    /// The bar's open island: the plugin, where it opens, and its activity once read.
    island: Option<Island>,
    /// When the island last closed: the click on the pill that closed it (as a click outside) must not reopen it.
    /// When the island last closed, and whose it was: the press on its own pill closes it as a click outside.
    island_closed: Option<(Instant, String)>,
    /// Counts island openings and reads, for the same reason as `generation`.
    island_reads: u64,
    island_focus: FocusHandle,
    /// Move focus into the island at its next paint, so Escape and Tab work there.
    island_focus_pending: bool,
    /// `HELIOS_SHELL_OPEN=island`: open the first pill's island once it shows (for screenshots and checks).
    island_at_start: bool,
    _subscriptions: Vec<Subscription>,
}

struct Island {
    plugin: String,
    at: Point<Pixels>,
    widget: Option<PluginWidget>,
    /// Which opening this is, so each plays the entrance once.
    opened: u64,
}

/// The island's width.
const ISLAND_WIDTH: f32 = 380.;

impl PluginSurface {
    /// The top bar's plugin pills.
    pub fn bar(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        Self::new(store, "dynamic_bar", true, cx)
    }

    /// The desktop's plugin cards for the active workspace.
    pub fn workspace(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        Self::new(store, "workspace", false, cx)
    }

    fn new(store: Entity<Store>, surface: &'static str, compact: bool, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = vec![cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify())];
        if compact {
            // The island closes with the other popovers.
            subscriptions.push(cx.subscribe(&store, |this, _, event, cx| {
                if matches!(event, StoreEvent::ResetView | StoreEvent::Drawer | StoreEvent::Palette) {
                    this.close_island(cx);
                }
            }));
        } else {
            // Another workspace (or the hub's new snapshot) may want other plugins.
            subscriptions.push(cx.subscribe(&store, |this, _, event, cx| {
                if *event == StoreEvent::Apps {
                    this.read(cx);
                }
            }));
        }
        let mut this = Self {
            store,
            surface,
            compact,
            widgets: Vec::new(),
            generation: 0,
            workspace_due: HashMap::new(),
            workspace_reading: false,
            island: None,
            island_closed: None,
            island_reads: 0,
            panel_bounds: gpui::ScrollHandle::new(),
            island_focus: cx.focus_handle(),
            island_focus_pending: false,
            island_at_start: compact && std::env::var("HELIOS_SHELL_OPEN").is_ok_and(|v| v == "island"),
            _subscriptions: subscriptions,
        };
        this.read(cx);
        this
    }

    /// The plugins this surface may show: any for the bar; the active workspace's for the desktop.
    fn wanted(&self, cx: &Context<Self>) -> Option<Vec<String>> {
        if self.compact {
            return None;
        }
        Some(self.store.read(cx).active_workspace().map(|w| w.plugins.clone()).unwrap_or_default())
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        if let Some(wanted) = self.wanted(cx) {
            self.read_workspace(wanted, cx);
            return;
        }
        let surface = self.surface;
        let read = cx.background_spawn(async move { plugins::widgets(surface, None) });
        cx.spawn(async move |this, cx| {
            let widgets = read.await;
            let wait = widgets
                .iter()
                .filter_map(|w| w.widget.refresh_after_ms)
                .min()
                .map(|ms| Duration::from_millis(u64::from(ms)).max(FASTEST))
                .unwrap_or(if widgets.is_empty() { IDLE } else { SHOWN });
            let alive = this
                .update(cx, |this, cx| {
                    if this.generation != generation {
                        return false;
                    }
                    if this.widgets != widgets {
                        this.widgets = widgets;
                        cx.notify();
                    }
                    if std::mem::take(&mut this.island_at_start) {
                        match this.widgets.first() {
                            Some(first) => {
                                let plugin = first.plugin.clone();
                                this.toggle_island(plugin, gpui::point(px(f32::MAX / 2.), px(0.)), cx);
                            }
                            None => this.island_at_start = true,
                        }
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

    fn read_workspace(&mut self, wanted: Vec<String>, cx: &mut Context<Self>) {
        let previous_len = self.widgets.len();
        self.widgets.retain(|widget| wanted.contains(&widget.plugin));
        if self.widgets.len() != previous_len {
            cx.notify();
        }
        if self.workspace_reading || wanted.is_empty() {
            return;
        }

        let now = Instant::now();
        self.workspace_due.retain(|plugin, due| *due > now || wanted.contains(plugin));
        let (wanted, next) = workspace_reads(wanted, &self.workspace_due, now);
        if wanted.is_empty() {
            let Some(next) = next else { return };
            let generation = self.generation;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(next.saturating_duration_since(Instant::now())).await;
                let _ = this.update(cx, |this, cx| {
                    if this.generation == generation {
                        this.read(cx);
                    }
                });
            })
            .detach();
            return;
        }

        // Keep one batch in flight across workspace switches. Its results can still update shared cards,
        // but only if the latest workspace allows them when it returns.
        self.workspace_reading = true;
        let surface = self.surface;
        let read = cx.background_spawn(async move {
            let widgets = plugins::widgets(surface, Some(&wanted));
            (wanted, widgets, Instant::now())
        });
        cx.spawn(async move |this, cx| {
            let (requested, mut widgets, finished) = read.await;
            let _ = this.update(cx, |this, cx| {
                this.workspace_reading = false;
                let wanted = this.wanted(cx).unwrap_or_default();
                for plugin in &requested {
                    let wait = widgets.iter().find(|widget| &widget.plugin == plugin).map_or(IDLE, |widget| {
                        widget
                            .widget
                            .refresh_after_ms
                            .map_or(SHOWN, |ms| Duration::from_millis(u64::from(ms)).max(FASTEST))
                    });
                    this.workspace_due.insert(plugin.clone(), finished + wait);
                }
                let mut next = this.widgets.clone();
                next.retain(|widget| !requested.contains(&widget.plugin));
                widgets.retain(|widget| wanted.contains(&widget.plugin));
                next.extend(widgets);
                next.sort_by_key(|widget| widget.order);
                if this.widgets != next {
                    this.widgets = next;
                    cx.notify();
                }
                this.read(cx);
            });
        })
        .detach();
    }

    fn slide(&mut self, plugin: &str, compact: bool, index: usize, value: f32, cx: &mut Context<Self>) {
        let widget = if self.compact && !compact {
            self.island.as_mut().and_then(|island| island.widget.as_mut()).filter(|widget| widget.plugin == plugin)
        } else {
            self.widgets.iter_mut().find(|widget| widget.plugin == plugin)
        };
        let Some(node) = widget.and_then(|widget| widget.widget.nodes.get_mut(index)) else { return };
        if node.kind != NodeKind::Slider || (node.value.unwrap_or_default() as f32 - value).abs() < f32::EPSILON {
            return;
        }
        let Some(action) = node.action.clone() else { return };
        node.value = Some(f64::from(value));
        cx.notify();
        self.run(plugin.to_owned(), action, cx);
    }

    fn run(&mut self, plugin: String, action: String, cx: &mut Context<Self>) {
        let run = cx.background_spawn(async move { plugins::invoke(&plugin, &action) });
        cx.spawn(async move |this, cx| {
            if let Err(error) = run.await {
                eprintln!("helios-gpui-shell: plugin action failed: {error}");
            }
            let _ = this.update(cx, |this, cx| {
                this.read(cx);
                if this.island.is_some() {
                    this.read_island(cx);
                }
            });
        })
        .detach();
    }

    /// A click on a pill: opens that plugin's island under it, or closes the open one.
    fn toggle_island(&mut self, plugin: String, at: Point<Pixels>, cx: &mut Context<Self>) {
        let same = self.island.as_ref().is_some_and(|island| island.plugin == plugin);
        if self.island.is_some() {
            self.close_island(cx);
            if same {
                return;
            }
        } else if self
            .island_closed
            .as_ref()
            .is_some_and(|(at, closed)| *closed == plugin && at.elapsed() < Duration::from_millis(300))
        {
            // The press on this pill already closed its island, as a click outside. Another pill still opens.
            return;
        }
        self.island_reads += 1;
        self.island = Some(Island { plugin, at, widget: None, opened: self.island_reads });
        self.island_focus_pending = true;
        self.read_island(cx);
        cx.notify();
    }

    fn close_island(&mut self, cx: &mut Context<Self>) {
        if let Some(island) = self.island.take() {
            self.island_reads += 1;
            self.island_closed = Some((Instant::now(), island.plugin));
            cx.notify();
        }
    }

    /// Asks Core for the open island's activity, then again as often as it wants while the island stays open.
    fn read_island(&mut self, cx: &mut Context<Self>) {
        let Some(island) = &self.island else { return };
        self.island_reads += 1;
        let reads = self.island_reads;
        let plugin = island.plugin.clone();
        let read = cx.background_spawn(async move { plugins::widgets("island", Some(&[plugin])).pop() });
        cx.spawn(async move |this, cx| {
            let widget = read.await;
            let wait = widget.as_ref().map(|w| {
                w.widget.refresh_after_ms.map_or(SHOWN, |ms| Duration::from_millis(u64::from(ms)).max(FASTEST))
            });
            let alive = this
                .update(cx, |this, cx| {
                    if this.island_reads != reads {
                        return false;
                    }
                    match (widget, &mut this.island) {
                        (Some(widget), Some(island)) => {
                            if island.widget.as_ref() != Some(&widget) {
                                island.widget = Some(widget);
                                cx.notify();
                            }
                            true
                        }
                        // The activity ended (or the plugin went away): nothing to show.
                        _ => {
                            this.close_island(cx);
                            false
                        }
                    }
                })
                .unwrap_or(false);
            let Some(wait) = wait.filter(|_| alive) else { return };
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| {
                if this.island_reads == reads {
                    this.read_island(cx);
                }
            });
        })
        .detach();
    }

    /// The open island, under its pill.
    fn island_view(
        &mut self,
        t: &helios_theme::Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let island = self.island.as_ref()?;
        let widget = island.widget.as_ref()?;
        if std::mem::take(&mut self.island_focus_pending) {
            window.focus(&self.island_focus, cx);
        }
        let entity = cx.entity();
        let (close, escape) = (entity.clone(), entity.clone());
        let children = children_of(&widget.widget);
        let tree = node(t, &widget.widget, 0, &children, &island.plugin, &entity, false);
        let viewport = window.viewport_size();
        let left = (island.at.x - px(ISLAND_WIDTH / 2.)).max(px(8.)).min(viewport.width - px(ISLAND_WIDTH + 8.));
        Some(
            deferred(
                anchored()
                    .anchor(Corner::TopLeft)
                    .position(gpui::point(left, px(t.metrics.top_bar_height + 6.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        popover_surface(t)
                            .id("plugin-island")
                            .track_scroll(&self.panel_bounds)
                            .role(Role::Dialog)
                            .aria_label(widget.widget.title.clone())
                            .track_focus(&self.island_focus)
                            .occlude()
                            .w(px(ISLAND_WIDTH))
                            .p(px(14.))
                            .flex()
                            .flex_col()
                            .gap(px(10.))
                            .on_mouse_down_out(move |_, _, cx| close.update(cx, |this, cx| this.close_island(cx)))
                            .on_key_down(move |event, _, cx| {
                                if event.keystroke.key == "escape" {
                                    cx.stop_propagation();
                                    escape.update(cx, |this, cx| this.close_island(cx));
                                }
                            })
                            .child(
                                div()
                                    .text_size(px(t.type_scale.label))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hsla(t.color.text_secondary))
                                    .child(widget.widget.title.clone()),
                            )
                            .child(tree)
                            // Grows out of the pill: a short fade and slide, once per opening.
                            .with_animation(
                                ElementId::NamedInteger("plugin-island-enter".into(), island.opened),
                                Animation::new(Duration::from_millis(if crate::win32::animations_enabled() {
                                    200
                                } else {
                                    1
                                }))
                                .with_easing(ease_out_quint()),
                                |panel, delta| panel.opacity(delta).mt(px(-8. * (1. - delta))),
                            ),
                    ),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }
}

/// Select only eligible plugins for this batch, and remember the earliest future deadline.
fn workspace_reads(
    mut wanted: Vec<String>,
    due: &HashMap<String, Instant>,
    now: Instant,
) -> (Vec<String>, Option<Instant>) {
    let mut next = None;
    wanted.retain(|plugin| match due.get(plugin).copied() {
        Some(deadline) if deadline > now => {
            next = Some(next.map_or(deadline, |next: Instant| next.min(deadline)));
            false
        }
        _ => true,
    });
    (wanted, next)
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

impl Render for PluginSurface {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = if self.compact { crate::theme::floating_theme(cx) } else { bar_theme(cx) };
        let entity = cx.entity();
        let compact = self.compact;

        let open = self.island.as_ref().map(|island| island.plugin.clone());
        let views = self.widgets.iter().map(|plugin| {
            let children = children_of(&plugin.widget);
            let tree = node(&t, &plugin.widget, 0, &children, &plugin.plugin, &entity, compact);
            let id = SharedString::from(format!("plugin-{}-{}", self.surface, plugin.plugin));
            if compact {
                let toggle = entity.clone();
                let name = plugin.plugin.clone();
                div()
                    .id(id)
                    // A pill opens the plugin's island: its activity, larger and with its controls.
                    .role(Role::Button)
                    .aria_label(plugin.widget.title.clone())
                    .aria_expanded(open.as_deref() == Some(plugin.plugin.as_str()))
                    .tab_index(0)
                    .cursor_pointer()
                    .hover(|s| s.bg(gpui::white().opacity(0.09)))
                    .tooltip(tooltip(plugin.widget.title.clone()))
                    .on_click(move |event, _, cx| {
                        let at = event.position();
                        toggle.update(cx, |this, cx| this.toggle_island(name.clone(), at, cx));
                    })
                    .h(px(26.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .rounded_full()
                    .bg(gpui::white().opacity(0.05))
                    .border_1()
                    .border_color(hsla(t.color.hairline))
                    .child(tree)
                    .into_any_element()
            } else {
                widget_surface(&t)
                    .id(id)
                    .role(Role::Group)
                    .aria_label(plugin.widget.title.clone())
                    .min_w(px(260.))
                    .child(
                        div()
                            .text_size(px(t.type_scale.label))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hsla(t.color.text_secondary))
                            .child(plugin.widget.title.clone()),
                    )
                    .child(tree)
                    .into_any_element()
            }
        });
        div()
            .flex()
            .items_center()
            .gap(px(if compact { 6. } else { 12. }))
            .when(!compact && !self.widgets.is_empty(), |row| row.flex_wrap().items_start().pb(px(16.)))
            .children(views)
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
    entity: &Entity<PluginSurface>,
    compact: bool,
) -> AnyElement {
    let item = &widget.nodes[index];
    let color = match item.emphasis {
        Emphasis::Normal => hsla(t.color.text_body),
        Emphasis::Muted => hsla(t.color.text_secondary),
        Emphasis::Strong => hsla(t.color.text_primary),
        Emphasis::Accent => hsla(t.color.accent_bright),
    };
    let text = item.text.clone().unwrap_or_default();
    let nested = || children[index].iter().map(|&child| node(t, widget, child, children, plugin, entity, compact));
    match item.kind {
        // The bar lays everything in a row; the desktop stacks columns, lists and cards.
        NodeKind::Row => div().flex().items_center().gap(px(8.)).children(nested()).into_any_element(),
        NodeKind::Column | NodeKind::List | NodeKind::Card | NodeKind::Expander => div()
            .flex()
            .when(compact, |c| c.items_center().gap(px(8.)))
            .when(!compact, |c| c.flex_col().gap(px(10.)))
            .children(nested())
            .into_any_element(),
        NodeKind::Text => div()
            .max_w(px(if compact { 180. } else { 360. }))
            .when(compact, |text| text.truncate())
            .text_size(px(if compact || item.emphasis != Emphasis::Strong { t.type_scale.label } else { 22. }))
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
            Some(glyph) => icon(glyph, if compact { 13. } else { 16. }, color).into_any_element(),
            None => div().into_any_element(),
        },
        NodeKind::Progress => {
            let value = item.value.unwrap_or(0.).clamp(0., 1.) as f32;
            div()
                // Fixed in the bar; elsewhere it takes the room its row leaves (an island's row also holds buttons).
                .when(compact, |bar| bar.w(px(56.)))
                .when(!compact, |bar| bar.w_full().min_w(px(60.)).max_w(px(220.)))
                .h(px(4.))
                .rounded_full()
                .bg(gpui::white().opacity(0.12))
                .child(div().h_full().w(gpui::relative(value)).rounded_full().bg(hsla(t.color.accent_bright)))
                .into_any_element()
        }
        NodeKind::Slider => {
            let value = item.value.unwrap_or_default() as f32;
            let lit = crate::quick::lit_segments(value);
            let id = SharedString::from(format!("plugin-slider-{plugin}-{index}"));
            let label = if text.is_empty() { item.action.as_ref().unwrap_or(&item.key).clone() } else { text };
            let (entity, plugin) = (entity.clone(), plugin.to_owned());
            let set = move |value, cx: &mut gpui::App| {
                entity.update(cx, |this, cx| this.slide(&plugin, compact, index, value, cx));
            };
            let set_key = set.clone();
            let set_accessible = set.clone();
            let enabled = item.action.is_some();
            div()
                .id(id.clone())
                .role(Role::Slider)
                .aria_label(label)
                .aria_min_numeric_value(0.)
                .aria_max_numeric_value(1.)
                .aria_numeric_value(f64::from(value))
                .when(enabled, |slider| {
                    slider
                        .tab_index(0)
                        .focus_visible(|style| style.bg(gpui::white().opacity(0.09)))
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .on_key_down(move |event, _, cx| {
                            if let Some(value) = super::control_center::nudge(value, &event.keystroke.key) {
                                cx.stop_propagation();
                                set_key(value, cx);
                            }
                        })
                        .on_a11y_action(AccessibleAction::SetValue, move |data, _, cx| {
                            if let Some(gpui::accesskit::ActionData::NumericValue(value)) = data
                                && value.is_finite()
                            {
                                set_accessible(value.clamp(0., 1.) as f32, cx);
                            }
                        })
                })
                .when(compact, |slider| slider.w(px(96.)))
                .when(!compact, |slider| slider.w_full().min_w(px(60.)).max_w(px(220.)))
                .h(px(if compact { 20. } else { 24. }))
                .flex()
                .items_center()
                .children((0..=crate::quick::SEGMENTS).map(move |segment| {
                    let down = set.clone();
                    let drag = set.clone();
                    let value = segment as f32 / crate::quick::SEGMENTS as f32;
                    div()
                        .id(ElementId::NamedInteger(id.clone(), segment as u64))
                        .flex_1()
                        .h_full()
                        .px(px(1.))
                        .flex()
                        .items_center()
                        .when(enabled, |segment| {
                            segment
                                .cursor_pointer()
                                .on_mouse_down(MouseButton::Left, move |_, _, cx| down(value, cx))
                                .on_mouse_move(move |event, _, cx| {
                                    if event.pressed_button == Some(MouseButton::Left) {
                                        drag(value, cx);
                                    }
                                })
                        })
                        .child(div().w_full().h(px(4.)).rounded_full().bg(if segment > 0 && segment <= lit {
                            hsla(t.color.accent_bright)
                        } else {
                            gpui::white().opacity(0.12)
                        }))
                }))
                .into_any_element()
        }
        NodeKind::Button => {
            let glyph = item.icon.as_deref().and_then(plugin_glyph);
            let label: SharedString =
                if text.is_empty() { item.action.clone().unwrap_or_default() } else { text }.into();
            let action = item.action.clone();
            let plugin = plugin.to_string();
            let entity = entity.clone();
            let accent = item.emphasis == Emphasis::Accent;
            div()
                .id(SharedString::from(format!("plugin-action-{index}")))
                .role(Role::Button)
                .aria_label(label.clone())
                .tab_index(0)
                .flex()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .rounded_full()
                .cursor_pointer()
                .hover(|s| s.bg(gpui::white().opacity(0.1)))
                .tooltip(tooltip(label.clone()))
                .map(|button| match (compact, glyph) {
                    (true, Some(glyph)) => button.size(px(20.)).child(icon(glyph, 12., color)),
                    (true, None) => {
                        button.h(px(20.)).px(px(6.)).text_size(px(11.)).text_color(color).child(label.clone())
                    }
                    (false, glyph) => button
                        .h(px(32.))
                        .px(px(14.))
                        .border_1()
                        .border_color(hsla(t.color.hairline))
                        .when(accent, |b| b.bg(hsla(t.color.accent)))
                        .text_size(px(12.5))
                        .text_color(hsla(t.color.text_primary))
                        .when_some(glyph, |b, glyph| b.child(icon(glyph, 13., hsla(t.color.text_primary))))
                        .child(label.clone()),
                })
                .when_some(action, |button, action| {
                    button.on_click(move |_, _, cx| {
                        // The button acts; the pill around it (in the bar) must not also open the island.
                        cx.stop_propagation();
                        let (plugin, action) = (plugin.clone(), action.clone());
                        entity.update(cx, |this, cx| this.run(plugin, action, cx));
                    })
                })
                .into_any_element()
        }
    }
}

impl super::bar_popup::Panel for PluginSurface {
    const ROOT_TAB_TRAVERSAL: bool = true;

    fn active(&self) -> Option<(&gpui::ScrollHandle, &FocusHandle)> {
        self.island.as_ref().is_some_and(|i| i.widget.is_some()).then_some((&self.panel_bounds, &self.island_focus))
    }
    fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.close_island(cx);
    }
    fn body(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let t = crate::theme::floating_theme(cx);
        self.island_view(&t, window, cx).unwrap_or_else(|| div().into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_reads_only_plugins_whose_own_deadline_has_arrived() {
        let now = Instant::now();
        let fast = now + FASTEST;
        let slow = now + Duration::from_secs(10);
        let due = HashMap::from([("fast".into(), fast), ("slow".into(), slow), ("old".into(), now)]);
        let wanted = vec!["slow".into(), "fast".into(), "new".into()];
        assert_eq!(workspace_reads(wanted.clone(), &due, now), (vec!["new".into()], Some(fast)));
        assert_eq!(workspace_reads(vec!["slow".into(), "fast".into()], &due, now), (vec![], Some(fast)));
        assert_eq!(workspace_reads(wanted, &due, fast), (vec!["fast".into(), "new".into()], Some(slow)));
    }
}
