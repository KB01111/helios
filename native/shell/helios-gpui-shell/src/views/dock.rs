//! Dock controls and app icons sit above a low shelf. Only the app artwork moves, so pointer targets stay fixed.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Bounds, Context, Entity, FontWeight, ImageSource, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, ParentElement, Pixels, Point, Render, RenderImage, Role, SharedString, StatefulInteractiveElement,
    Styled, Subscription, Task, Window, WindowVisibility, anchored, deferred, div, img, point, px, size,
};

use super::dock_preview::LiveThumbnail;
use super::widgets::{MenuItem, MenuState, icon_button, render_menu, tooltip};
use crate::store::{DockApp, Store, StoreEvent};
use crate::theme::{ThemeGlobal, glass_fill, glass_shadow, glyph, hsla, icon, theme};
use crate::win32;

const SLOT: f32 = 50.;
const GAP: f32 = 4.;
const PREVIEW_DELAY: Duration = Duration::from_millis(330);
const WAVE_DURATION: Duration = Duration::from_millis(160);
const PREVIEW_ENTER: Duration = Duration::from_millis(180);
const PREVIEW_EXIT: Duration = Duration::from_millis(140);
const MAX_PRESENT_FAILURES: u8 = 3;

#[derive(Clone, Copy, Default)]
struct Wave {
    x: f32,
    strength: f32,
}

impl Wave {
    fn amount(self, index: usize) -> f32 {
        let distance = (self.x - index as f32 * (SLOT + GAP)).abs();
        let weight = (1. - distance / (2. * (SLOT + GAP))).max(0.);
        self.strength * weight * weight
    }
}

struct Motion {
    from: Wave,
    to: Wave,
    started: Instant,
    enabled: bool,
}

impl Motion {
    fn sample(&self, now: Instant) -> (Wave, bool) {
        let progress = now.duration_since(self.started).as_secs_f32() / WAVE_DURATION.as_secs_f32();
        if !self.enabled || progress >= 1. {
            return (self.to, false);
        }
        let eased = 1. - (1. - progress).powi(3);
        (
            Wave {
                x: self.from.x + (self.to.x - self.from.x) * eased,
                strength: self.from.strength + (self.to.strength - self.from.strength) * eased,
            },
            true,
        )
    }

    fn retarget(&mut self, x: Option<f32>) {
        let to = Wave { x: x.unwrap_or(self.to.x), strength: if x.is_some() && self.enabled { 1. } else { 0. } };
        if to.x == self.to.x && to.strength == self.to.strength {
            return;
        }
        let now = Instant::now();
        let (mut from, _) = self.sample(now);
        if from.strength == 0. {
            from.x = to.x;
        }
        (self.from, self.to, self.started) = (from, to, now);
    }
}

struct Card {
    source: Option<(isize, u32)>,
    title: String,
    icon: Option<Arc<RenderImage>>,
    running: bool,
    image: Option<LiveThumbnail>,
    present_failures: u8,
}

struct Hover {
    id: String,
    index: usize,
}

fn source_for(app: &DockApp) -> Option<(isize, u32)> {
    app.preview_window().map(|window| (window.hwnd, window.pid))
}

struct PreviewMotion {
    from: f32,
    visible: bool,
    started: Instant,
}

impl PreviewMotion {
    fn new(animate: bool, now: Instant) -> Self {
        Self { from: if animate { 0. } else { 1. }, visible: true, started: now }
    }

    fn sample(&self, now: Instant) -> (f32, bool) {
        let target = if self.visible { 1. } else { 0. };
        let duration = if self.visible { PREVIEW_ENTER } else { PREVIEW_EXIT };
        let elapsed = now.duration_since(self.started);
        if self.from == target || elapsed >= duration {
            return (target, false);
        }
        let progress = elapsed.as_secs_f32() / duration.as_secs_f32();
        let eased = if self.visible { 1. - (1. - progress).powi(3) } else { progress * progress };
        (self.from + (target - self.from) * eased, true)
    }

    fn retarget(&mut self, visible: bool, animate: bool, now: Instant) {
        if self.visible != visible {
            self.from = if animate {
                self.sample(now).0
            } else if visible {
                1.
            } else {
                0.
            };
            self.visible = visible;
            self.started = now;
        }
    }
}

struct Preview {
    id: String,
    anchor: Bounds<Pixels>,
    card: Card,
    motion: PreviewMotion,
}

impl Card {
    fn open(app: &DockApp, store: &Store, window: &Window) -> Self {
        let source = app.preview_window();
        Self {
            source: source_for(app),
            title: source.map_or_else(|| app.title.clone(), |window| window.title.clone()),
            icon: store.icons.get(&app.key).cloned().flatten(),
            running: !app.windows.is_empty(),
            image: source.and_then(|source| LiveThumbnail::open(window, source)),
            present_failures: 0,
        }
    }
}

pub struct Dock {
    store: Entity<Store>,
    menu: Option<(MenuState, SharedString)>,
    slots: Rc<RefCell<Vec<Bounds<Pixels>>>>,
    hover: Option<Hover>,
    preview: Option<Preview>,
    show_card: Option<Task<()>>,
    motion: Motion,
    _subscriptions: Vec<Subscription>,
}

impl Dock {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe_global::<ThemeGlobal>(|this, cx| {
                this.dismiss(cx);
                cx.notify();
            }),
            cx.observe_window_bounds(window, |this, _, cx| this.dismiss(cx)),
            cx.observe_window_visibility(window, |this, visibility, _, cx| {
                if visibility != WindowVisibility::Visible {
                    this.dismiss(cx);
                } else {
                    this.store.update(cx, Store::refresh_windows);
                }
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() {
                    this.dismiss(cx);
                }
            }),
            cx.subscribe(&store, |this, store, event, cx| {
                if matches!(event, StoreEvent::Drawer | StoreEvent::Windowed | StoreEvent::Mode | StoreEvent::ResetView)
                {
                    this.dismiss(cx);
                }
                if *event == StoreEvent::Running {
                    let entries = &store.read(cx).dock;
                    if this
                        .hover
                        .as_ref()
                        .is_some_and(|hover| !entries.get(hover.index).is_some_and(|app| app.id() == hover.id))
                    {
                        this.dismiss(cx);
                    }
                }
                if matches!(event, StoreEvent::Running | StoreEvent::Icons | StoreEvent::Drawer | StoreEvent::Apps) {
                    cx.notify();
                }
            }),
        ];
        Self {
            store,
            menu: None,
            slots: Rc::default(),
            hover: None,
            preview: None,
            show_card: None,
            motion: Motion {
                from: Wave::default(),
                to: Wave::default(),
                started: Instant::now() - WAVE_DURATION,
                enabled: true,
            },
            _subscriptions: subscriptions,
        }
    }

    pub fn dismiss(&mut self, cx: &mut Context<Self>) {
        let had_preview = self.preview.take().is_some();
        self.show_card = None;
        if self.hover.take().is_some() || had_preview {
            self.motion.retarget(None);
            cx.notify();
        }
    }

    fn leave_hover(&mut self, cx: &mut Context<Self>) {
        self.show_card = None;
        if self.hover.take().is_some() {
            if let Some(preview) = &mut self.preview {
                preview.motion.retarget(false, self.motion.enabled, Instant::now());
            }
            self.motion.retarget(None);
            cx.notify();
        }
    }

    fn pointer_moved(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.is_some() || self.store.read(cx).drawer.is_some() {
            return;
        }
        let hit = {
            let slots = self.slots.borrow();
            slots.iter().position(|slot| slot.contains(&position)).and_then(|index| {
                let app = self.store.read(cx).dock.get(index)?;
                Some((index, app.id().to_owned(), f32::from(position.x - slots[0].center().x)))
            })
        };
        let Some((index, id, x)) = hit else {
            self.leave_hover(cx);
            return;
        };
        if self.hover.as_ref().is_none_or(|hover| hover.id != id) {
            if self.hover.is_none() {
                self.motion.enabled = win32::animations_enabled();
            }
            let returning = self.preview.as_mut().is_some_and(|preview| {
                let same_icon = preview.id == id;
                preview.motion.retarget(same_icon, self.motion.enabled, Instant::now());
                same_icon
            });
            self.hover = Some(Hover { id, index });
            self.show_card = (!returning).then(|| {
                cx.spawn_in(window, async move |dock, cx| {
                    cx.background_executor().timer(PREVIEW_DELAY).await;
                    let _ = dock.update_in(cx, |this, window, cx| this.open_card(window, cx));
                })
            });
            cx.notify();
        }
        if self.motion.enabled && ((x - self.motion.to.x).abs() >= 0.5 || self.motion.to.strength == 0.) {
            self.motion.retarget(Some(x));
            cx.notify();
        }
    }

    fn open_card(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(hover) = self.hover.as_ref() else { return };
        let slots = self.slots.borrow();
        let Some(&slot) = slots.get(hover.index) else { return };
        if !window.is_window_hovered() || !slot.contains(&window.mouse_position()) {
            return;
        }
        let store = self.store.read(cx);
        let Some(app) = store.dock.get(hover.index).filter(|app| app.id() == hover.id) else { return };
        self.preview = Some(Preview {
            id: hover.id.clone(),
            anchor: slot,
            card: Card::open(app, store, window),
            motion: PreviewMotion::new(self.motion.enabled, Instant::now()),
        });
        cx.notify();
    }

    fn refresh_card(&mut self, window: &Window, cx: &Context<Self>) {
        let Some(preview) = self.preview.as_mut().filter(|preview| preview.motion.visible) else { return };
        let Some(hover) = self.hover.as_ref() else { return };
        let store = self.store.read(cx);
        let Some(app) = store.dock.get(hover.index).filter(|app| app.id() == hover.id) else { return };
        if preview.card.source != source_for(app) {
            preview.card = Card::open(app, store, window);
        } else {
            let title = app.preview_window().map_or(&app.title, |window| &window.title);
            preview.card.title.clone_from(title);
            preview.card.running = !app.windows.is_empty();
        }
    }

    fn render_card(
        &mut self,
        window: &mut Window,
        t: &helios_theme::Theme,
        reveal: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let preview = self.preview.as_mut()?;
        let card = &mut preview.card;
        let slot = preview.anchor;
        let viewport = window.viewport_size();
        if viewport.width < px(32.) {
            return None;
        }
        let max_width = px(320.).min(viewport.width - px(16.));
        // The thumbnail HWND aligns with the frame's 1px border and 5px inner gutter.
        let inset = px(6.);
        let fitted = card.image.as_ref().map(|image| image.fitted_size(size(max_width - inset * 2., px(176.))));
        let width = fitted.map_or(px(0.), |media| media.width + inset * 2.).max(px(190.).min(max_width));
        let left = (slot.center().x - width / 2.).clamp(px(8.), viewport.width - width - px(8.));
        let bottom = slot.top() - px(23. - 8. * (1. - reveal));
        let image_visible = card.image.as_mut().zip(fitted).is_some_and(|(image, media)| {
            let origin = point(left + (width - media.width) / 2., bottom - inset - media.height);
            image.present(Bounds::new(origin, media), window.scale_factor(), reveal)
        });
        if image_visible {
            card.present_failures = 0;
        } else if let Some(image) = &mut card.image {
            card.present_failures += 1;
            if card.present_failures == MAX_PRESENT_FAILURES || !preview.motion.visible {
                card.image = None;
            } else {
                image.hide();
                cx.on_next_frame(window, |_, _, cx| cx.notify());
            }
        }
        let rim = hsla(t.color.hairline);
        let title = div()
            .h(px(32.))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .when(card.running, |this| this.border_b_1().border_color(rim))
            .children(card.icon.clone().map(|icon| img(ImageSource::Render(icon)).size(px(16.)).flex_none()))
            .child(div().min_w_0().truncate().child(card.title.clone()));
        let content =
            div()
                .w(width)
                .opacity(reveal)
                .bg(hsla(t.color.glass_elevated).opacity(1.))
                .text_color(hsla(t.color.text_primary))
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .border_1()
                .border_color(rim)
                .rounded(px(t.metrics.popover_radius - 4.))
                .shadow(glass_shadow(t))
                .flex()
                .flex_col()
                .child(title)
                .children(fitted.filter(|_| image_visible).map(|media| {
                    div().m(px(5.)).h(media.height).rounded(px(4.)).bg(hsla(t.color.glass_base).opacity(1.))
                }))
                .when(card.running && !image_visible, |this| {
                    this.child(
                        div()
                            .h(px(28.))
                            .px(px(10.))
                            .flex()
                            .items_center()
                            .text_size(px(12.))
                            .text_color(hsla(t.color.text_secondary))
                            .child("Preview unavailable"),
                    )
                });
        Some(
            deferred(anchored().anchor(gpui::Anchor::BottomLeft).position(point(left, bottom)).child(content))
                .into_any_element(),
        )
    }
}

fn divider(t: &helios_theme::Theme) -> impl IntoElement {
    div().flex_none().mx(px(8.)).w(px(1.)).h(px(16.)).bg(hsla(t.color.divider))
}

impl Dock {
    /// The hub's workspaces as desktops: Desktop (the apps pinned to it) and one pill per workspace. The selected one
    /// shows its name in a wash of the accent; the others show their initial. `None` without workspaces.
    fn desktops(&self, t: &helios_theme::Theme, cx: &mut Context<Self>) -> Option<gpui::Stateful<gpui::Div>> {
        let store = self.store.read(cx);
        if store.workspaces.is_empty() {
            return None;
        }
        let active = store.active_workspace().map(|workspace| workspace.id.clone());
        let mut choices: Vec<(Option<String>, String)> = vec![(None, "Desktop".to_string())];
        choices.extend(store.workspaces.iter().map(|w| (Some(w.id.clone()), w.name.clone())));
        let count = choices.len();
        let accent_bright = hsla(t.color.accent_bright);
        let pills = choices.into_iter().enumerate().map(|(index, (id, name))| {
            let selected = id == active;
            let select = self.store.clone();
            let chosen = id.clone();
            let initial = name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
            div()
                .id(SharedString::from(format!("desktop-{index}")))
                .role(Role::RadioButton)
                .aria_label(format!("{name} desktop"))
                .aria_toggled(if selected { gpui::Toggled::True } else { gpui::Toggled::False })
                .aria_position_in_set(index + 1)
                .aria_size_of_set(count)
                .tab_index(0)
                .h(px(32.))
                .min_w(px(32.))
                .px(px(if selected { 12. } else { 0. }))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .rounded(px(t.metrics.control_radius))
                .border_1()
                .border_color(gpui::transparent_black())
                .focus_visible(move |s| s.border_color(accent_bright))
                .when(selected, |pill| pill.bg(accent_bright.opacity(0.16)).border_color(accent_bright.opacity(0.35)))
                .cursor_pointer()
                .hover(|s| s.bg(gpui::white().opacity(0.06)))
                .text_size(px(12.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if selected { hsla(t.color.text_primary) } else { hsla(t.color.text_body) })
                .when(!selected, |pill| pill.tooltip(tooltip(name.clone())))
                .on_click(move |_, _, cx| select.update(cx, |store, cx| store.set_workspace(chosen.clone(), cx)))
                .map(|pill| match (&id, selected) {
                    (None, _) => pill
                        .child(icon(glyph::HOME, 14., if selected { accent_bright } else { hsla(t.color.text_body) }))
                        .when(selected, |pill| pill.child(name.clone())),
                    (Some(_), true) => pill.child(name.clone()),
                    (Some(_), false) => pill.child(initial),
                })
        });
        Some(
            div()
                .id("desktops")
                .role(Role::RadioGroup)
                .aria_label("Desktops")
                .flex()
                .items_center()
                .gap(px(2.))
                .children(pills),
        )
    }
}

impl Render for Dock {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.hover.is_some() && !window.is_window_hovered() {
            self.leave_hover(cx);
        }
        let now = Instant::now();
        let (wave, animating) = self.motion.sample(now);
        let (reveal, preview_animating) =
            self.preview.as_ref().map_or((0., false), |preview| preview.motion.sample(now));
        if reveal == 0. && !preview_animating {
            self.preview = None;
        }
        self.refresh_card(window, cx);
        if animating || preview_animating {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        let t = theme(cx);
        let accent_bright = hsla(t.color.accent_bright);
        let drawer_open = self.store.read(cx).drawer.is_some();
        let entries = self.store.read(cx).dock.clone();
        if self.menu.as_ref().is_some_and(|(_, id)| !entries.iter().any(|app| app.id() == id.as_ref()))
            && let Some((menu, _)) = self.menu.take()
        {
            menu.restore_focus(window, cx);
        }

        let orb_store = self.store.clone();
        let orb = div()
            .id("orb")
            .role(Role::Button)
            // Ctrl+Space opens the same All apps list, whose field searches every installed app.
            .aria_label("Search apps")
            .aria_description("Opens All apps with its search field")
            .aria_keyshortcuts("Control+Space")
            // Would also name the drawer with aria-controls, which gpui-fast 0.1.20 lacks (see gpui-shell.md).
            .aria_expanded(drawer_open)
            .tab_index(0)
            .focus_visible(move |s| s.border_color(accent_bright))
            .size(px(40.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(gpui::linear_gradient(
                135.,
                gpui::linear_color_stop(accent_bright, 0.),
                gpui::linear_color_stop(hsla(t.color.button_from), 1.),
            ))
            // No idle bloom: the accent marks state, so the orb is a flat accent disc with a hairline.
            .border_1()
            .border_color(gpui::white().opacity(0.18))
            .cursor_pointer()
            .hover(|s| s.border_color(gpui::white().opacity(0.8)))
            .tooltip(tooltip("Search apps (Ctrl+Space)"))
            .on_click(move |_, _, cx| orb_store.update(cx, |s, cx| s.set_drawer(Some(Default::default()), cx)))
            .child(icon(glyph::LOGO, 21., crate::theme::hsla(crate::access::on_accent())));

        let all_store = self.store.clone();
        let all_apps = div()
            .id("all-apps")
            .role(Role::Button)
            .aria_label("All apps")
            .aria_expanded(drawer_open)
            .tab_index(0)
            .border_1()
            .border_color(gpui::transparent_black())
            .focus_visible(move |s| s.rounded(px(6.)).border_color(accent_bright))
            .flex_none()
            .h(px(40.))
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(13.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(if drawer_open { accent_bright } else { hsla(t.color.text_body) })
            .cursor_pointer()
            .hover(move |style| style.text_color(accent_bright))
            .on_click(move |_, _, cx| {
                all_store.update(cx, |s, cx| {
                    let next = if s.drawer.is_some() { None } else { Some(Default::default()) };
                    s.set_drawer(next, cx)
                })
            })
            .child(icon(glyph::ALL_APPS, 13., accent_bright))
            .child("All apps");

        let desktops = self.desktops(&t, cx);

        let quick_store = self.store.clone();
        let bell_store = self.store.clone();
        let utilities = div()
            .flex()
            .items_center()
            .gap(px(2.))
            .child(icon_button(&t, "dev", glyph::CODE, "Terminal", |_, _| {
                let _ = win32::shell_open("wt.exe", None, None, None);
            }))
            .child(icon_button(&t, "notifications", glyph::BELL, "Notifications", move |_, cx| {
                bell_store.update(cx, |store, cx| store.open_notifications(cx));
            }))
            // Helios's own Control Center: Windows' quick settings belong to Explorer, which is gone in Xbox mode.
            .child(icon_button(&t, "quick", glyph::BOLT, "Control Center", move |_, cx| {
                quick_store.update(cx, |store, cx| store.open_control_center(cx));
            }))
            .child(icon_button(&t, "media", glyph::MUSIC, "Sound and media", |_, _| {
                let _ = win32::shell_open("ms-settings:apps-volume", None, None, None);
            }));

        let apps = entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let image = self.store.update(cx, |store, _| store.icon(&entry.key, &entry.icon_source));
                let id = SharedString::from(entry.id().to_owned());
                let activate = id.clone();
                let context = id.clone();
                let amount = wave.amount(index);
                // Restrained magnification: at most 1.25× and a 4 px lift.
                let artwork_size = px(32. + 8. * amount);
                let artwork = div()
                    .absolute()
                    .bottom(px(9. + 4. * amount))
                    .left(px(SLOT / 2.) - artwork_size / 2.)
                    .size(artwork_size)
                    .flex()
                    .items_center()
                    .justify_center()
                    .map(|this| match image {
                        Some(image) => this.child(img(ImageSource::Render(image)).size_full()),
                        None => this.rounded(px(9.)).bg(hsla(t.color.glass_elevated)).child(
                            div()
                                .text_size(px(17. + 3. * amount))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(accent_bright)
                                .child(
                                    entry
                                        .title
                                        .chars()
                                        .next()
                                        .map(|c| c.to_uppercase().to_string())
                                        .unwrap_or_default(),
                                ),
                        ),
                    });
                let description = match (entry.windows.len(), entry.focused) {
                    (0, _) => "Pinned".to_string(),
                    (_, true) => "Running, in front".to_string(),
                    (1, false) => "Running".to_string(),
                    (count, false) => format!("Running, {count} windows"),
                };
                div()
                    .id(id)
                    .role(Role::Button)
                    .aria_label(entry.title.clone())
                    .aria_description(description)
                    .aria_position_in_set(index + 1)
                    .aria_size_of_set(entries.len())
                    .tab_index(0)
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .focus_visible(|s| s.rounded(px(6.)).border_color(accent_bright))
                    .relative()
                    .w(px(SLOT))
                    .h(px(46.))
                    .flex_none()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.dismiss(cx);
                        this.store.update(cx, |s, cx| s.activate_dock(activate.as_ref(), cx));
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            this.dismiss(cx);
                            let menu = MenuState::open(event.position, window, cx);
                            this.menu = Some((menu, context.clone()));
                            cx.notify();
                        }),
                    )
                    .child(artwork)
                    .when(!entry.windows.is_empty(), |this| {
                        this.child(
                            div()
                                .absolute()
                                .bottom(px(1.))
                                .left(px((SLOT - 4.) / 2.))
                                .size(px(4.))
                                .rounded_full()
                                .bg(if entry.focused { accent_bright } else { hsla(t.color.text_secondary) }),
                        )
                    })
            })
            .collect::<Vec<_>>();

        let add_store = self.store.clone();
        let customize = icon_button(&t, "customize", glyph::ADD, "Pin apps to the dock", move |_, cx| {
            add_store.update(cx, |s, cx| s.set_drawer(Some(Default::default()), cx))
        });

        let menu = self.menu.as_ref().and_then(|(menu, id)| {
            let entry = entries.iter().find(|app| app.id() == id.as_ref())?;
            let entity = cx.entity().downgrade();
            let mut items = Vec::new();
            if let Some(app) = entry.app.clone() {
                let pinned = self.store.read(cx).state.dock_apps.contains(&app.id);
                let (open_store, pin_store, open_app, pin_app) =
                    (self.store.clone(), self.store.clone(), app.clone(), app);
                items.push(MenuItem::new("Open new window", move |_, cx| {
                    open_store.update(cx, |s, cx| s.launch(&open_app, false, cx))
                }));
                items.push(MenuItem::new(if pinned { "Unpin from dock" } else { "Pin to dock" }, move |_, cx| {
                    pin_store.update(cx, |s, cx| s.toggle_dock_app(&pin_app.id, cx))
                }));
            }
            if !entry.windows.is_empty() {
                let id = entry.id().to_owned();
                let store = self.store.clone();
                items.push(MenuItem::new("Bring to front", move |_, cx| {
                    if let Some(window) =
                        store.read(cx).dock.iter().find(|app| app.id() == id).and_then(|app| app.windows.first())
                    {
                        win32::focus_task_window(window);
                    }
                }));
            }
            let label = format!("{} options", entry.title);
            Some(render_menu(&t, "dock-menu", label, menu, items, move |window, cx| {
                let _ = entity.update(cx, |this, cx| {
                    if let Some((menu, _)) = this.menu.take() {
                        menu.restore_focus(window, cx);
                    }
                    cx.notify();
                });
            }))
        });

        let slots = self.slots.clone();
        let rail = div()
            .id("dock-apps")
            .role(Role::Toolbar)
            .aria_label("Dock")
            // The scroll surface has room for the lifted artwork above the shelf.
            .h(px(t.metrics.dock_height + 24.))
            .mt(px(-24.))
            .pt(px(24.))
            .min_w_0()
            .overflow_x_scroll()
            .overflow_y_hidden()
            .flex()
            .items_center()
            .on_hover(cx.listener(|this, hovered, _, cx| {
                if !hovered {
                    this.leave_hover(cx);
                }
            }))
            .on_mouse_move(cx.listener(|this, event: &gpui::MouseMoveEvent, window, cx| {
                if event.pressed_button.is_none() {
                    this.pointer_moved(event.position, window, cx);
                } else {
                    this.leave_hover(cx);
                }
            }))
            .on_scroll(cx.listener(|this, _, _, cx| this.dismiss(cx)))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(GAP))
                    .children(apps)
                    .on_children_prepainted(move |bounds, _, _| *slots.borrow_mut() = bounds),
            );
        let card = self.render_card(window, &t, reveal, cx);
        div()
            .relative()
            .flex()
            .items_center()
            .max_w((window.viewport_size().width - px(24.)).max(px(0.)))
            .h(px(t.metrics.dock_height))
            .px(px(10.))
            .gap(px(2.))
            // A floating Layer 1 glass pill.
            .rounded(px(t.metrics.popover_radius))
            .bg(glass_fill(&t))
            .border_1()
            .border_color(hsla(t.color.hairline))
            .shadow(glass_shadow(&t))
            .child(orb)
            .child(divider(&t))
            .child(div().flex().items_center().gap(px(6.)).child(all_apps).child(utilities))
            .children(desktops.map(|desktops| div().flex().items_center().child(divider(&t)).child(desktops)))
            .when(!entries.is_empty(), |this| this.child(divider(&t)).child(rail))
            .child(divider(&t))
            .child(customize)
            .children(menu)
            .children(card)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_reverses_from_its_current_opacity_and_stops_after_exit() {
        let now = Instant::now();
        let mut motion = PreviewMotion::new(true, now);
        assert_eq!(motion.sample(now), (0., true));
        let leaving = now + PREVIEW_ENTER / 2;
        let halfway = motion.sample(leaving).0;
        assert!(halfway > 0. && halfway < 1.);
        motion.retarget(false, true, leaving);
        assert_eq!(motion.sample(leaving), (halfway, true));

        let returning = leaving + PREVIEW_EXIT / 2;
        let fading = motion.sample(returning).0;
        assert!(fading > 0. && fading < halfway);
        motion.retarget(true, true, returning);
        assert_eq!(motion.sample(returning), (fading, true));
        let shown = returning + PREVIEW_ENTER;
        assert_eq!(motion.sample(shown), (1., false));
        motion.retarget(false, true, shown);
        assert_eq!(motion.sample(shown + PREVIEW_EXIT), (0., false));
    }

    #[test]
    fn preview_snaps_with_windows_animations_disabled() {
        let now = Instant::now();
        let mut motion = PreviewMotion::new(false, now);
        assert_eq!(motion.sample(now), (1., false));
        motion.retarget(false, false, now);
        assert_eq!(motion.sample(now), (0., false));
        motion.retarget(true, false, now);
        assert_eq!(motion.sample(now), (1., false));
    }

    #[test]
    fn magnification_peaks_at_the_pointer_and_falls_off_to_the_neighbors() {
        let wave = Wave { x: 2. * (SLOT + GAP), strength: 1. };
        assert!(wave.amount(2) > wave.amount(1));
        assert_eq!(wave.amount(1), wave.amount(3));
        assert!(wave.amount(1) > wave.amount(0));
        assert_eq!(wave.amount(4), 0.);
    }

    #[test]
    fn easing_settles_without_requesting_more_frames() {
        let now = Instant::now();
        let motion = Motion { from: Wave::default(), to: Wave { x: 0., strength: 1. }, started: now, enabled: true };
        let (initial, animating) = motion.sample(now);
        assert!(animating);
        assert_eq!(initial.strength, 0.);
        let (halfway, animating) = motion.sample(now + WAVE_DURATION / 2);
        assert!(animating && halfway.strength > 0. && halfway.strength < 1.);
        let (final_wave, animating) = motion.sample(now + WAVE_DURATION);
        assert!(!animating);
        assert_eq!(final_wave.strength, 1.);
    }
}
