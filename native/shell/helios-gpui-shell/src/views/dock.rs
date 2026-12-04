//! The dock: one floating glass pill in four zones divided by hairlines. (1) the ✦ orb, the quick launcher;
//! (2) All apps and a few non-duplicated utilities; (3) pinned and running apps, with a glowing pill under each
//! running one; (4) `+` to pin more. It repaints only when the set of running apps or their focus changes.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Context, ElementId, Entity, FontWeight, ImageSource, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    ParentElement, Render, StatefulInteractiveElement, Styled, Subscription, Window, div, img, point, px,
};

use super::widgets::{MenuItem, MenuState, icon_button, render_menu, tooltip};
use crate::store::{DockApp, Store, StoreEvent};
use crate::theme::{ThemeGlobal, active_pill, chip, chip_hover, glyph, hsla, icon, island, theme};
use crate::win32;

pub struct Dock {
    store: Entity<Store>,
    menu: Option<(MenuState, DockApp)>,
    _subscriptions: Vec<Subscription>,
}

impl Dock {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify()),
            cx.subscribe(&store, |_, _, event, cx| {
                if matches!(event, StoreEvent::Running | StoreEvent::Icons | StoreEvent::Drawer) {
                    cx.notify();
                }
            }),
        ];
        Self { store, menu: None, _subscriptions: subscriptions }
    }
}

fn divider(t: &helios_theme::Theme) -> impl IntoElement {
    div().mx(px(8.)).w(px(1.)).h(px(28.)).bg(hsla(t.color.divider))
}

impl Render for Dock {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let accent = hsla(t.color.accent);
        let accent_bright = hsla(t.color.accent_bright);
        let drawer_open = self.store.read(cx).drawer.is_some();
        let entries = self.store.read(cx).dock.clone();

        let orb_store = self.store.clone();
        let orb = div()
            .id("orb")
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
            .shadow(vec![gpui::BoxShadow {
                color: accent.opacity(0.45),
                offset: point(px(0.), px(0.)),
                blur_radius: px(16.),
                spread_radius: px(1.),
                inset: false,
            }])
            .border_1()
            .border_color(accent_bright.opacity(0.7))
            .cursor_pointer()
            .hover(|s| s.border_color(gpui::white().opacity(0.8)))
            .tooltip(tooltip("Search apps (Ctrl+Space)"))
            .on_click(move |_, _, cx| orb_store.update(cx, |s, cx| s.set_drawer(Some(Default::default()), cx)))
            .child(icon(glyph::LOGO, 21., gpui::white()));

        let all_store = self.store.clone();
        let all_apps = (if drawer_open { active_pill(&t) } else { chip(&t) })
            .id("all-apps")
            .h(px(40.))
            .px(px(14.))
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(13.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(hsla(t.color.text_primary))
            .cursor_pointer()
            .hover(chip_hover(&t))
            .on_click(move |_, _, cx| {
                all_store.update(cx, |s, cx| {
                    let next = if s.drawer.is_some() { None } else { Some(Default::default()) };
                    s.set_drawer(next, cx)
                })
            })
            .child(icon(glyph::ALL_APPS, 13., accent_bright))
            .child("All apps");

        let utilities = div()
            .flex()
            .items_center()
            .gap(px(2.))
            .child(icon_button(&t, "dev", glyph::CODE, "Terminal", |_, _| {
                let _ = win32::shell_open("wt.exe", None, None, None);
            }))
            .child(icon_button(&t, "notifications", glyph::BELL, "Notifications", |_, _| {
                let _ = win32::shell_open("ms-actioncenter:", None, None, None);
            }))
            .child(icon_button(&t, "quick", glyph::BOLT, "Quick settings", |_, _| {
                let _ = win32::shell_open("ms-actioncenter:controlcenter/&showFooter=true", None, None, None);
            }))
            .child(icon_button(&t, "media", glyph::MUSIC, "Sound and media", |_, _| {
                let _ = win32::shell_open("ms-settings:apps-volume", None, None, None);
            }));

        let apps = entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let image = self.store.update(cx, |store, _| store.icon(&entry.key, &entry.icon_source));
                let key = entry.key.clone();
                let context = entry.clone();
                let running = entry.windows > 0;
                div()
                    .id(ElementId::NamedInteger("dock-app".into(), index as u64))
                    .relative()
                    .size(px(44.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(12.))
                    .cursor_pointer()
                    .when(entry.focused, |this| this.bg(gpui::white().opacity(0.08)))
                    .hover(|s| s.top(px(-3.)).bg(gpui::white().opacity(0.10)))
                    .tooltip(tooltip(entry.title.clone()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.store.update(cx, |s, cx| s.activate_dock(&key, cx));
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            let menu = MenuState::open(event.position, window, cx);
                            this.menu = Some((menu, context.clone()));
                            cx.notify();
                        }),
                    )
                    .map(|this| match image {
                        Some(image) => this.child(img(ImageSource::Render(image)).size(px(30.))),
                        None => this.child(
                            div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).text_color(accent_bright).child(
                                entry.title.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default(),
                            ),
                        ),
                    })
                    .when(running, |this| {
                        this.child(
                            div()
                                .absolute()
                                .bottom(px(-5.))
                                .left(px(16.))
                                .w(px(12.))
                                .h(px(3.))
                                .rounded_full()
                                .bg(if entry.focused { accent_bright } else { accent_bright.opacity(0.55) })
                                .when(entry.focused, |this| {
                                    this.shadow(vec![gpui::BoxShadow {
                                        color: accent_bright.opacity(0.8),
                                        offset: point(px(0.), px(0.)),
                                        blur_radius: px(6.),
                                        spread_radius: px(0.),
                                        inset: false,
                                    }])
                                }),
                        )
                    })
            })
            .collect::<Vec<_>>();

        let add_store = self.store.clone();
        let customize = icon_button(&t, "customize", glyph::ADD, "Pin apps to the dock", move |_, cx| {
            add_store.update(cx, |s, cx| s.set_drawer(Some(Default::default()), cx))
        });

        let menu = self.menu.as_ref().map(|(menu, entry)| {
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
            if entry.windows > 0 {
                let key = entry.key.clone();
                items.push(MenuItem::new("Bring to front", move |_, _| win32::focus_app_window(&key)));
            }
            render_menu(&t, "dock-menu", menu, items, move |window, cx| {
                let _ = entity.update(cx, |this, cx| {
                    if let Some((menu, _)) = this.menu.take() {
                        menu.restore_focus(window, cx);
                    }
                    cx.notify();
                });
            })
        });

        island(&t)
            .h(px(t.metrics.dock_height))
            .px(px(10.))
            .gap(px(2.))
            .child(orb)
            .child(divider(&t))
            .child(div().flex().items_center().gap(px(6.)).child(all_apps).child(utilities))
            .when(!entries.is_empty(), |this| {
                this.child(divider(&t)).child(div().flex().items_center().gap(px(4.)).children(apps))
            })
            .child(divider(&t))
            .child(customize)
            .children(menu)
    }
}
