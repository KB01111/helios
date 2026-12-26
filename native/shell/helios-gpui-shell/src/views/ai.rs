//! Compact Layer-3 Helios AI drawer, inline settings panel, and shell-owned Consent Card.
//!
//! Strictly adheres to `idle · 0 redraws`: renders nothing when closed, schedules zero continuous animations or
//! timers, uses `crate::theme` tokens so all 3 themes and Windows accessibility modes apply automatically, and
//! masks/clears API keys immediately after sending them to `helios-core`.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Context, ElementId, Entity, FocusHandle, Focusable, FontWeight, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton, ParentElement, Render, Role, ScrollHandle, SharedString, StatefulInteractiveElement, Styled,
    Subscription, Window, div, px,
};
use helios_ipc::ai::{AiMode, ApprovalDecision, RiskLevel, StepTier};
use helios_theme::Theme;

use super::widgets::{icon_button, tooltip};
use crate::ai::{AiState, MessageRole, PendingApproval, UiMessage, UiStep};
use crate::theme::{ThemeGlobal, active_pill, chip, chip_hover, glyph, hsla, icon, mono, popover_surface, theme};

const DRAWER_WIDTH: f32 = 450.;
const MAX_PROMPT_CHARS: usize = 4096;
const MAX_SETTING_CHARS: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveField {
    Prompt,
    ProviderModel,
    BaseUrl,
    ApiKey,
}

pub struct AiDrawer {
    ai: Entity<AiState>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    prompt: String,
    provider_model_input: String,
    base_url_input: String,
    api_key_input: String,
    settings_synced: bool,
    active_field: ActiveField,
    _subscriptions: Vec<Subscription>,
}

impl AiDrawer {
    pub fn new(ai: Entity<AiState>, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify()),
            cx.observe(&ai, |this, ai, cx| {
                let state = ai.read(cx);
                if !state.open || !state.settings_open {
                    // Never retain a raw API key in memory when settings or the drawer closes.
                    this.api_key_input.clear();
                    if !state.settings_open {
                        this.settings_synced = false;
                        this.active_field = ActiveField::Prompt;
                    }
                } else if !this.settings_synced
                    && let Some(cfg) = &state.config
                {
                    this.provider_model_input = cfg.provider_model.clone();
                    this.base_url_input = cfg.base_url.clone().unwrap_or_default();
                    this.settings_synced = true;
                }
                cx.notify();
            }),
        ];
        Self {
            ai,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            prompt: String::new(),
            provider_model_input: String::new(),
            base_url_input: String::new(),
            api_key_input: String::new(),
            settings_synced: false,
            active_field: ActiveField::Prompt,
            _subscriptions: subscriptions,
        }
    }

    fn sync_settings_inputs(&mut self, cx: &mut Context<Self>) {
        if let Some(cfg) = self.ai.read(cx).config.clone() {
            self.provider_model_input = cfg.provider_model;
            self.base_url_input = cfg.base_url.unwrap_or_default();
            self.settings_synced = true;
        }
    }

    fn active_buffer_mut(&mut self) -> (&mut String, usize) {
        match self.active_field {
            ActiveField::Prompt => (&mut self.prompt, MAX_PROMPT_CHARS),
            ActiveField::ProviderModel => (&mut self.provider_model_input, MAX_SETTING_CHARS),
            ActiveField::BaseUrl => (&mut self.base_url_input, MAX_SETTING_CHARS),
            ActiveField::ApiKey => (&mut self.api_key_input, MAX_SETTING_CHARS),
        }
    }

    fn submit_prompt(&mut self, cx: &mut Context<Self>) {
        let text = self.prompt.trim().to_owned();
        if text.is_empty() {
            return;
        }
        if self.ai.update(cx, |ai, cx| ai.start_run(text, cx)) {
            self.prompt.clear();
            cx.notify();
        }
    }

    fn save_model_settings(&mut self, cx: &mut Context<Self>) {
        let pm = self.provider_model_input.clone();
        let url = self.base_url_input.clone();
        self.ai.update(cx, |ai, cx| ai.update_config(pm, url, cx));
    }

    fn submit_api_key(&mut self, cx: &mut Context<Self>) {
        let provider = self.current_provider(cx);
        let key = std::mem::take(&mut self.api_key_input);
        self.ai.update(cx, |ai, cx| ai.set_api_key(provider, key, cx));
        cx.notify();
    }

    fn clear_api_key(&mut self, cx: &mut Context<Self>) {
        let provider = self.current_provider(cx);
        self.api_key_input.clear();
        self.ai.update(cx, |ai, cx| ai.clear_api_key(provider, cx));
        cx.notify();
    }

    fn current_provider(&self, cx: &App) -> String {
        if !self.provider_model_input.trim().is_empty() {
            return AiState::provider_from_model(&self.provider_model_input);
        }
        let state = self.ai.read(cx);
        let pm = state
            .config
            .as_ref()
            .map(|c| c.provider_model.as_str())
            .or_else(|| state.status.as_ref().and_then(|s| s.provider_model.as_deref()))
            .unwrap_or("openai:gpt-4.1-mini");
        AiState::provider_from_model(pm)
    }

    fn on_key(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let state = self.ai.read(cx);
        if !state.open {
            return;
        }
        let settings_open = state.settings_open;
        let enabled = state.is_enabled();
        let can_start = state.can_start_run();
        let keystroke = &event.keystroke;
        let mods = keystroke.modifiers;

        if !enabled {
            return;
        }

        // Ctrl+V paste into the active text field.
        if mods.control && !mods.alt && !mods.platform && keystroke.key.eq_ignore_ascii_case("v") {
            if let Some(pasted) = cx.read_from_clipboard().and_then(|item| item.text()) {
                let single_line = self.active_field != ActiveField::Prompt;
                let (buf, limit) = self.active_buffer_mut();
                let mut count = buf.chars().count();
                for ch in pasted.chars() {
                    if count >= limit {
                        break;
                    }
                    if ch == '\r' || (single_line && ch == '\n') {
                        continue;
                    }
                    if !ch.is_control() || (!single_line && ch == '\n') {
                        buf.push(ch);
                        count += 1;
                    }
                }
                cx.notify();
            }
            cx.stop_propagation();
            return;
        }

        match keystroke.key.as_str() {
            "tab" if settings_open => {
                self.active_field = match (self.active_field, mods.shift) {
                    (ActiveField::ProviderModel, false) => ActiveField::BaseUrl,
                    (ActiveField::BaseUrl, false) => ActiveField::ApiKey,
                    (ActiveField::ApiKey, false) => ActiveField::ProviderModel,
                    (ActiveField::ProviderModel, true) => ActiveField::ApiKey,
                    (ActiveField::BaseUrl, true) => ActiveField::ProviderModel,
                    (ActiveField::ApiKey, true) => ActiveField::BaseUrl,
                    (ActiveField::Prompt, _) => ActiveField::ProviderModel,
                };
                cx.notify();
            }
            "enter" => match self.active_field {
                ActiveField::Prompt if can_start => self.submit_prompt(cx),
                ActiveField::ProviderModel | ActiveField::BaseUrl => self.save_model_settings(cx),
                ActiveField::ApiKey => self.submit_api_key(cx),
                _ => {}
            },
            "backspace" if mods.control => {
                self.active_buffer_mut().0.clear();
                cx.notify();
            }
            "backspace" => {
                self.active_buffer_mut().0.pop();
                cx.notify();
            }
            _ => {
                if mods.control || mods.alt || mods.platform {
                    return;
                }
                if let Some(typed) = keystroke.key_char.as_ref().filter(|s| s.chars().all(|c| !c.is_control())) {
                    let (buf, limit) = self.active_buffer_mut();
                    if buf.chars().count() + typed.chars().count() <= limit {
                        buf.push_str(typed);
                        cx.notify();
                    }
                }
            }
        }
        cx.stop_propagation();
    }

    fn render_disabled(&self, t: &Theme, state: &AiViewSnapshot, cx: &mut Context<Self>) -> impl IntoElement {
        let safe_mode = state.status.as_ref().is_some_and(|s| s.safe_mode);
        let offline = state.core_unavailable;
        let busy = state.busy;
        let pending_prompt = state.pending_prompt.clone();
        let pending_count = state.pending_count;
        let error = state.last_error.clone().or_else(|| state.status.as_ref().and_then(|s| s.error.clone()));

        div()
            .flex_1()
            .min_h_0()
            .p(px(22.))
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(14.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .size(px(34.))
                            .rounded(px(10.))
                            .bg(hsla(t.color.accent).opacity(0.16))
                            .border_1()
                            .border_color(hsla(t.color.accent_bright).opacity(0.35))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(glyph::BOLT, 18., hsla(t.color.accent_bright))),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(t.type_scale.headline))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hsla(t.color.text_primary))
                                    .child("Helios AI"),
                            )
                            .child(
                                div().text_size(px(t.type_scale.label)).text_color(hsla(t.color.text_secondary)).child(
                                    if safe_mode {
                                        "Blocked in Safe Mode"
                                    } else if offline {
                                        "Helios Core offline"
                                    } else {
                                        "Optional native plugin · Off by default"
                                    },
                                ),
                            ),
                    ),
            )
            .child(
                div().text_size(px(t.type_scale.body)).line_height(px(19.)).text_color(hsla(t.color.text_body)).child(
                    "Local-first desktop assistant running out-of-process under Helios Core. When disabled, it \
                         uses zero memory and zero CPU. API keys stay in Windows Credential Manager, and mutating or \
                         destructive actions always ask your approval here.",
                ),
            )
            .when_some(pending_prompt, |body, prompt| {
                body.child(
                    div()
                        .p(px(10.))
                        .rounded(px(t.metrics.control_radius))
                        .bg(gpui::white().opacity(0.04))
                        .border_1()
                        .border_color(hsla(t.color.hairline))
                        .text_size(px(t.type_scale.label))
                        .text_color(hsla(t.color.text_secondary))
                        .child(if state.reconciling_start {
                            format!("Queued ({pending_count}) · Waiting to verify the previous run: \"{prompt}\"")
                        } else {
                            format!("Queued ({pending_count}) · Ready to ask once enabled: \"{prompt}\"")
                        }),
                )
            })
            .when_some(error, |body, msg| {
                body.child(
                    div()
                        .p(px(10.))
                        .rounded(px(t.metrics.control_radius))
                        .bg(hsla(t.color.warn).opacity(0.12))
                        .border_1()
                        .border_color(hsla(t.color.warn).opacity(0.45))
                        .text_size(px(t.type_scale.label))
                        .text_color(hsla(t.color.text_primary))
                        .child(msg),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .pt(px(4.))
                    .child(
                        active_pill(t)
                            .id("ai-enable-btn")
                            .role(Role::Button)
                            .aria_label("Enable Helios AI Plugin")
                            .tab_index(0)
                            .h(px(32.))
                            .px(px(14.))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .text_size(px(t.type_scale.body))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hsla(t.color.text_primary))
                            .when(!safe_mode && !busy, |btn| {
                                btn.cursor_pointer().on_click(cx.listener(|this, _, _, cx| {
                                    this.ai.update(cx, |ai, cx| ai.set_enabled(true, cx));
                                }))
                            })
                            .when(safe_mode || busy, |btn| btn.opacity(0.5))
                            .child(icon(glyph::BOLT, 14., hsla(t.color.accent_bright)))
                            .child(if busy { "Enabling…" } else { "Enable Helios AI Plugin" }),
                    )
                    .when(offline || state.reconciling_start, |row| {
                        row.child(
                            chip(t)
                                .id("ai-retry-btn")
                                .role(Role::Button)
                                .aria_label("Retry AI status")
                                .h(px(32.))
                                .when(!state.refreshing_status, |btn| {
                                    btn.cursor_pointer().hover(chip_hover(t)).on_click(cx.listener(|this, _, _, cx| {
                                        this.ai.update(cx, |ai, cx| ai.refresh_status(cx));
                                    }))
                                })
                                .when(state.refreshing_status, |btn| btn.opacity(0.5).aria_description("Unavailable"))
                                .child(if state.refreshing_status { "Checking…" } else { "Retry" }),
                        )
                    })
                    .child(
                        chip(t)
                            .id("ai-open-mcp-disabled")
                            .role(Role::Button)
                            .aria_label("Open mcp.json")
                            .h(px(32.))
                            .cursor_pointer()
                            .hover(chip_hover(t))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.ai.update(cx, |ai, cx| ai.open_mcp_config(cx));
                            }))
                            .child(icon(glyph::FILE, 13., hsla(t.color.text_body)))
                            .child("Open mcp.json"),
                    ),
            )
    }

    fn render_consent_card(&self, t: &Theme, approval: &PendingApproval, cx: &mut Context<Self>) -> impl IntoElement {
        let (risk_label, risk_color) = match approval.risk {
            RiskLevel::Destructive => ("DESTRUCTIVE", hsla(t.color.warn)),
            RiskLevel::Mutating => ("MUTATING", hsla(t.color.accent_bright)),
            RiskLevel::ReadOnly => ("READ ONLY", hsla(t.color.good)),
        };

        // Each consent control is keyed to the exact rendered card. A new approval
        // must not inherit the previous button's pressed/hover interaction state.
        let card_id = |part| SharedString::from(format!("ai-{part}-{}-{}", approval.run_id, approval.approval_id));
        let deny_run_id = approval.run_id.clone();
        let deny_approval_id = approval.approval_id.clone();
        let allow_run_id = approval.run_id.clone();
        let allow_approval_id = approval.approval_id.clone();

        div()
            .id(card_id("consent-card"))
            .role(Role::AlertDialog)
            .aria_label(format!("Approval required: {}", approval.title))
            .flex_none()
            .mx(px(14.))
            .my(px(10.))
            .p(px(12.))
            .rounded(px(t.metrics.control_radius + 2.))
            .bg(hsla(t.color.glass_elevated))
            .border_1()
            .border_color(risk_color.opacity(0.75))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .px(px(6.))
                                    .py(px(2.))
                                    .rounded(px(4.))
                                    .bg(risk_color.opacity(0.18))
                                    .border_1()
                                    .border_color(risk_color.opacity(0.5))
                                    .text_size(px(10.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(risk_color)
                                    .child(risk_label),
                            )
                            .child(
                                mono(t)
                                    .text_size(px(11.5))
                                    .text_color(hsla(t.color.text_secondary))
                                    .child(approval.tool_name.clone()),
                            ),
                    )
                    .child(
                        div().text_size(px(10.5)).text_color(hsla(t.color.text_secondary)).child("Approval required"),
                    ),
            )
            .child(
                div()
                    .text_size(px(t.type_scale.body))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(t.color.text_primary))
                    .child(approval.title.clone()),
            )
            .child(
                mono(t)
                    .id(card_id("consent-preview"))
                    .max_h(px(120.))
                    .overflow_y_scroll()
                    .p(px(8.))
                    .rounded(px(t.metrics.control_radius))
                    .bg(gpui::black().opacity(0.28))
                    .border_1()
                    .border_color(hsla(t.color.hairline))
                    .text_size(px(11.5))
                    .text_color(hsla(t.color.text_primary))
                    .child(approval.preview.clone()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .pt(px(2.))
                    .child(
                        chip(t)
                            .id(card_id("approval-deny"))
                            .role(Role::Button)
                            .aria_label("Deny")
                            .tab_index(0)
                            .h(px(28.))
                            .px(px(12.))
                            .cursor_pointer()
                            .hover(chip_hover(t))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.ai.update(cx, |ai, cx| {
                                    ai.resolve_approval(&deny_run_id, &deny_approval_id, ApprovalDecision::Deny, cx);
                                });
                            }))
                            .child("Deny"),
                    )
                    .child(
                        active_pill(t)
                            .id(card_id("approval-allow"))
                            .role(Role::Button)
                            .aria_label("Allow Once")
                            .tab_index(0)
                            .h(px(28.))
                            .px(px(12.))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .text_size(px(t.type_scale.label))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hsla(t.color.text_primary))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.ai.update(cx, |ai, cx| {
                                    ai.resolve_approval(
                                        &allow_run_id,
                                        &allow_approval_id,
                                        ApprovalDecision::AllowOnce,
                                        cx,
                                    );
                                });
                            }))
                            .child("Allow Once"),
                    ),
            )
    }

    fn render_settings(&self, t: &Theme, state: &AiViewSnapshot, cx: &mut Context<Self>) -> impl IntoElement {
        let provider = self.current_provider(cx);
        let configured = state
            .config
            .as_ref()
            .map(|c| c.configured_providers.join(", "))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "None".into());
        let mcp_count = state
            .config
            .as_ref()
            .map(|c| c.mcp_server_count)
            .or_else(|| state.status.as_ref().map(|s| s.mcp_servers))
            .unwrap_or(0);
        let masked_key: String = "•".repeat(self.api_key_input.chars().count());
        let field = |id: &'static str,
                     label: &'static str,
                     value: String,
                     placeholder: &'static str,
                     which: ActiveField,
                     cx: &mut Context<Self>| {
            let active = self.active_field == which;
            let empty = value.is_empty();
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(div().text_size(px(11.)).text_color(hsla(t.color.text_secondary)).child(label))
                .child(
                    div()
                        .id(id)
                        .role(Role::TextInput)
                        .aria_label(label)
                        .h(px(30.))
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .rounded(px(t.metrics.control_radius))
                        .bg(gpui::white().opacity(0.04))
                        .border_1()
                        .border_color(if active { hsla(t.color.accent_bright) } else { hsla(t.color.hairline) })
                        .cursor_text()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                this.active_field = which;
                                window.focus(&this.focus, cx);
                                cx.notify();
                            }),
                        )
                        .child(
                            mono(t)
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(if empty {
                                    hsla(t.color.text_secondary)
                                } else {
                                    hsla(t.color.text_primary)
                                })
                                .child(if empty { placeholder.to_owned() } else { value }),
                        )
                        .when(active, |box_el| {
                            box_el.child(div().ml(px(1.)).w(px(2.)).h(px(14.)).bg(hsla(t.color.accent_bright)))
                        }),
                )
        };

        div()
            .id("ai-settings")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(t.type_scale.card_title))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(t.color.text_primary))
                    .child("Helios AI Settings"),
            )
            .child(field(
                "ai-field-model",
                "Model (provider:model)",
                self.provider_model_input.clone(),
                "openai:gpt-4.1-mini",
                ActiveField::ProviderModel,
                cx,
            ))
            .child(field(
                "ai-field-baseurl",
                "Base URL (optional — Ollama / LM Studio / custom)",
                self.base_url_input.clone(),
                "Default provider endpoint",
                ActiveField::BaseUrl,
                cx,
            ))
            .child(
                div().flex().items_center().justify_end().child(
                    active_pill(t)
                        .id("ai-save-model")
                        .role(Role::Button)
                        .aria_label("Save model settings")
                        .h(px(26.))
                        .px(px(12.))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .text_size(px(t.type_scale.label))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(hsla(t.color.text_primary))
                        .on_click(cx.listener(|this, _, _, cx| this.save_model_settings(cx)))
                        .child("Save Model & URL"),
                ),
            )
            .child(div().h(px(1.)).bg(hsla(t.color.divider)))
            .child(field(
                "ai-field-apikey",
                "API Key (stored in Windows Credential Manager)",
                masked_key,
                "Paste key and click Set",
                ActiveField::ApiKey,
                cx,
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(hsla(t.color.text_secondary))
                            .child(format!("Target: {provider} · Configured: {configured}")),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                chip(t)
                                    .id("ai-set-key")
                                    .role(Role::Button)
                                    .aria_label("Set API key")
                                    .cursor_pointer()
                                    .hover(chip_hover(t))
                                    .on_click(cx.listener(|this, _, _, cx| this.submit_api_key(cx)))
                                    .child("Set"),
                            )
                            .child(
                                chip(t)
                                    .id("ai-clear-key")
                                    .role(Role::Button)
                                    .aria_label("Clear API key")
                                    .cursor_pointer()
                                    .hover(chip_hover(t))
                                    .on_click(cx.listener(|this, _, _, cx| this.clear_api_key(cx)))
                                    .child("Clear"),
                            ),
                    ),
            )
            .child(div().h(px(1.)).bg(hsla(t.color.divider)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(t.type_scale.label))
                            .text_color(hsla(t.color.text_body))
                            .child(format!("MCP Servers: {mcp_count}")),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                chip(t)
                                    .id("ai-reload-mcp")
                                    .role(Role::Button)
                                    .aria_label("Reload MCP")
                                    .cursor_pointer()
                                    .hover(chip_hover(t))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.ai.update(cx, |ai, cx| ai.reload_mcp(cx));
                                    }))
                                    .child("Reload MCP"),
                            )
                            .child(
                                chip(t)
                                    .id("ai-open-mcp")
                                    .role(Role::Button)
                                    .aria_label("Open mcp.json")
                                    .cursor_pointer()
                                    .hover(chip_hover(t))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.ai.update(cx, |ai, cx| ai.open_mcp_config(cx));
                                    }))
                                    .child("Open mcp.json"),
                            ),
                    ),
            )
            .child(div().h(px(1.)).bg(hsla(t.color.divider)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        chip(t)
                            .id("ai-clear-history")
                            .role(Role::Button)
                            .aria_label("Clear History")
                            .cursor_pointer()
                            .hover(chip_hover(t))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.ai.update(cx, |ai, cx| ai.clear_history(cx));
                            }))
                            .child(icon(glyph::CLEAR, 12., hsla(t.color.text_body)))
                            .child("Clear History"),
                    )
                    .child(
                        chip(t)
                            .id("ai-disable-plugin")
                            .role(Role::Button)
                            .aria_label("Disable Plugin")
                            .border_color(hsla(t.color.warn).opacity(0.45))
                            .cursor_pointer()
                            .hover(chip_hover(t))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.api_key_input.clear();
                                this.ai.update(cx, |ai, cx| ai.set_enabled(false, cx));
                            }))
                            .child("Disable Plugin"),
                    ),
            )
            .when_some(state.status_message.clone(), |body, msg| {
                body.child(div().text_size(px(11.5)).text_color(hsla(t.color.good)).child(msg))
            })
            .when_some(state.last_error.clone(), |body, msg| {
                body.child(div().text_size(px(11.5)).text_color(hsla(t.color.warn)).child(msg))
            })
    }

    fn render_step_pill(&self, t: &Theme, index: usize, step: &UiStep, cx: &mut Context<Self>) -> impl IntoElement {
        let tier_label = match step.tier {
            StepTier::Instant => "Instant",
            StepTier::Native => "Helios",
            StepTier::Mcp => "MCP",
        };
        let dot_color = match step.ok {
            Some(true) => hsla(t.color.good),
            Some(false) => hsla(t.color.warn),
            None => hsla(t.color.accent_bright),
        };
        let duration = match step.duration_ms {
            Some(ms) => format!("{ms} ms"),
            None => "…".into(),
        };
        let step_id = step.step_id.clone();

        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                chip(t)
                    .id(ElementId::NamedInteger("ai-step".into(), index as u64))
                    .role(Role::Button)
                    .aria_label(format!("{tier_label} tool {}", step.tool_name))
                    .aria_expanded(step.expanded)
                    .h(px(22.))
                    .px(px(8.))
                    .cursor_pointer()
                    .hover(chip_hover(t))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.ai.update(cx, |ai, cx| ai.toggle_step(&step_id, cx));
                    }))
                    .child(div().size(px(6.)).rounded_full().bg(dot_color))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hsla(t.color.text_secondary))
                            .child(tier_label),
                    )
                    .child(
                        mono(t).text_size(px(11.)).text_color(hsla(t.color.text_primary)).child(step.tool_name.clone()),
                    )
                    .child(mono(t).text_size(px(10.5)).text_color(hsla(t.color.text_secondary)).child(duration)),
            )
            .when(step.expanded && !step.summary.is_empty(), |col| {
                col.child(
                    mono(t)
                        .p(px(8.))
                        .rounded(px(t.metrics.control_radius))
                        .bg(gpui::white().opacity(0.03))
                        .border_1()
                        .border_color(hsla(t.color.hairline))
                        .text_size(px(11.))
                        .text_color(hsla(t.color.text_body))
                        .child(step.summary.clone()),
                )
            })
    }

    fn render_messages(&self, t: &Theme, state: &AiViewSnapshot, cx: &mut Context<Self>) -> impl IntoElement {
        if state.messages.is_empty() && state.steps.is_empty() {
            return div()
                .flex_1()
                .min_h_0()
                .p(px(22.))
                .flex()
                .flex_col()
                .justify_center()
                .gap(px(10.))
                .child(
                    div()
                        .text_size(px(t.type_scale.body))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(hsla(t.color.text_primary))
                        .child("Ask Helios AI or run a desktop command."),
                )
                .child(
                    div()
                        .text_size(px(t.type_scale.label))
                        .line_height(px(18.))
                        .text_color(hsla(t.color.text_secondary))
                        .child(
                            "Instant commands like \"switch to work\", \"tile code\", or \"helios status\" execute \
                             locally in milliseconds with zero API tokens.",
                        ),
                )
                .when_some(state.last_error.clone(), |col, msg| {
                    col.child(
                        div()
                            .mt(px(4.))
                            .p(px(10.))
                            .rounded(px(t.metrics.control_radius))
                            .bg(hsla(t.color.warn).opacity(0.12))
                            .border_1()
                            .border_color(hsla(t.color.warn).opacity(0.45))
                            .text_size(px(t.type_scale.label))
                            .text_color(hsla(t.color.text_primary))
                            .child(msg),
                    )
                })
                .into_any_element();
        }

        let mut items = Vec::new();
        let mut step_idx = 0usize;

        for (i, msg) in state.messages.iter().enumerate() {
            items.push(render_message_bubble(t, i, msg).into_any_element());
            if let Some(run_id) = &msg.run_id {
                let matching: Vec<&UiStep> = state.steps.iter().filter(|s| &s.run_id == run_id).collect();
                if !matching.is_empty() {
                    let mut pill_row = div().flex().flex_wrap().gap(px(6.));
                    for step in matching {
                        pill_row = pill_row.child(self.render_step_pill(t, step_idx, step, cx));
                        step_idx += 1;
                    }
                    items.push(pill_row.into_any_element());
                }
            }
        }

        // Show any steps whose run_id does not yet have a message bubble.
        let orphan_steps: Vec<&UiStep> = state
            .steps
            .iter()
            .filter(|s| !state.messages.iter().any(|m| m.run_id.as_deref() == Some(s.run_id.as_str())))
            .collect();
        if !orphan_steps.is_empty() {
            let mut pill_row = div().flex().flex_wrap().gap(px(6.));
            for step in orphan_steps {
                pill_row = pill_row.child(self.render_step_pill(t, step_idx, step, cx));
                step_idx += 1;
            }
            items.push(pill_row.into_any_element());
        }

        if let Some(err) = &state.last_error {
            items.push(
                div()
                    .p(px(10.))
                    .rounded(px(t.metrics.control_radius))
                    .bg(hsla(t.color.warn).opacity(0.12))
                    .border_1()
                    .border_color(hsla(t.color.warn).opacity(0.45))
                    .text_size(px(t.type_scale.label))
                    .text_color(hsla(t.color.text_primary))
                    .child(err.clone())
                    .into_any_element(),
            );
        }

        div()
            .id("ai-messages")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .p(px(14.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .children(items)
            .into_any_element()
    }

    fn render_input_bar(
        &self,
        t: &Theme,
        state: &AiViewSnapshot,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let running = state.active_run_id.is_some();
        let mode_label = match state.mode {
            AiMode::Auto => "Auto",
            AiMode::Chat => "Chat",
            AiMode::Act => "Act",
        };
        let prompt_empty = self.prompt.is_empty();
        let prompt_active = focused && !state.settings_open && self.active_field == ActiveField::Prompt;

        div()
            .flex_none()
            .p(px(12.))
            .border_t_1()
            .border_color(hsla(t.color.divider))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .id("ai-prompt-box")
                    .role(Role::TextInput)
                    .aria_label("Ask Helios AI")
                    .aria_value(SharedString::from(self.prompt.clone()))
                    .aria_placeholder("Ask Helios AI…")
                    .min_h(px(36.))
                    .px(px(10.))
                    .py(px(8.))
                    .flex()
                    .items_center()
                    .rounded(px(t.metrics.control_radius))
                    .bg(gpui::white().opacity(0.04))
                    .border_1()
                    .border_color(if prompt_active { hsla(t.color.accent_bright) } else { hsla(t.color.hairline) })
                    .cursor_text()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.active_field = ActiveField::Prompt;
                            window.focus(&this.focus, cx);
                            cx.notify();
                        }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(t.type_scale.body))
                            .text_color(if prompt_empty {
                                hsla(t.color.text_secondary)
                            } else {
                                hsla(t.color.text_primary)
                            })
                            .child(if prompt_empty {
                                "Ask Helios AI… (Enter to send)".to_owned()
                            } else {
                                self.prompt.clone()
                            }),
                    )
                    .when(prompt_active && !prompt_empty, |box_el| {
                        box_el.child(div().ml(px(1.)).w(px(2.)).h(px(16.)).bg(hsla(t.color.accent_bright)))
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        chip(t)
                            .id("ai-mode-pill")
                            .role(Role::Button)
                            .aria_label(format!("AI mode: {mode_label}"))
                            .cursor_pointer()
                            .hover(chip_hover(t))
                            .tooltip(tooltip("Cycle mode: Auto (instant + tools), Chat (no tools), Act (agentic)"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.ai.update(cx, |ai, cx| ai.cycle_mode(cx));
                            }))
                            .child(format!("Mode · {mode_label}")),
                    )
                    .child(if running {
                        chip(t)
                            .id("ai-stop-btn")
                            .role(Role::Button)
                            .aria_label("Stop run")
                            .h(px(26.))
                            .px(px(12.))
                            .border_color(hsla(t.color.warn).opacity(0.65))
                            .bg(hsla(t.color.warn).opacity(0.14))
                            .text_color(hsla(t.color.text_primary))
                            .cursor_pointer()
                            .tooltip(tooltip("Stop current run (Esc)"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.ai.update(cx, |ai, cx| ai.stop_run(cx));
                            }))
                            .child("Stop (Esc)")
                            .into_any_element()
                    } else if state.reconciling_start && !state.refreshing_status {
                        chip(t)
                            .id("ai-reconcile-retry-btn")
                            .role(Role::Button)
                            .aria_label("Retry AI status")
                            .h(px(26.))
                            .px(px(12.))
                            .cursor_pointer()
                            .hover(chip_hover(t))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.ai.update(cx, |ai, cx| ai.refresh_status(cx));
                            }))
                            .child("Retry status")
                            .into_any_element()
                    } else {
                        active_pill(t)
                            .id("ai-send-btn")
                            .role(Role::Button)
                            .aria_label("Send prompt")
                            .h(px(26.))
                            .px(px(12.))
                            .flex()
                            .items_center()
                            .text_size(px(t.type_scale.label))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hsla(t.color.text_primary))
                            .when(state.can_start_run, |btn| {
                                btn.cursor_pointer().on_click(cx.listener(|this, _, _, cx| this.submit_prompt(cx)))
                            })
                            .when_some(state.send_description(), |btn, description| {
                                btn.opacity(0.5).aria_description(description)
                            })
                            .child(state.send_label())
                            .into_any_element()
                    }),
            )
    }
}

fn render_message_bubble(t: &Theme, index: usize, msg: &UiMessage) -> gpui::Stateful<gpui::Div> {
    let is_user = msg.role == MessageRole::User;
    div()
        .id(ElementId::NamedInteger("ai-msg".into(), index as u64))
        .w_full()
        .flex()
        .when(is_user, |row| row.justify_end())
        .child(
            div()
                .max_w(gpui::relative(if is_user { 0.85 } else { 1.0 }))
                .px(px(11.))
                .py(px(8.))
                .rounded(px(t.metrics.control_radius + 2.))
                .when(is_user, |bubble| {
                    bubble
                        .bg(hsla(t.color.accent).opacity(0.20))
                        .border_1()
                        .border_color(hsla(t.color.accent_bright).opacity(0.35))
                })
                .when(!is_user, |bubble| {
                    bubble.bg(gpui::white().opacity(0.03)).border_1().border_color(hsla(t.color.hairline))
                })
                .text_size(px(t.type_scale.body))
                .line_height(px(19.))
                .text_color(hsla(t.color.text_primary))
                .child(if msg.content.is_empty() { "Thinking…".to_owned() } else { msg.content.clone() }),
        )
}

impl Focusable for AiDrawer {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for AiDrawer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.ai.read(cx).clone_view();
        if !state.open {
            return div().into_any_element();
        }
        let t = theme(cx);
        let m = &t.metrics;
        let translucent = t.color.glass_elevated.alpha() < 1.;
        let focused = self.focus.is_focused(window);
        let enabled = state.is_enabled();
        let model_label = state
            .config
            .as_ref()
            .map(|c| c.provider_model.clone())
            .or_else(|| state.status.as_ref().and_then(|s| s.provider_model.clone()))
            .unwrap_or_else(|| "Model".into());

        let ai_close = self.ai.clone();
        let ai_esc = self.ai.clone();

        let header = div()
            .flex_none()
            .h(px(46.))
            .px(px(14.))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .border_b_1()
            .border_color(hsla(t.color.divider))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .min_w_0()
                    .child(icon(glyph::BOLT, 15., hsla(t.color.accent_bright)))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(t.type_scale.body))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hsla(t.color.text_primary))
                            .child("Helios AI"),
                    )
                    .when(enabled, |left| {
                        left.child(
                            chip(&t)
                                .id("ai-model-chip")
                                .role(Role::Button)
                                .aria_label(format!("Active model {model_label}"))
                                .max_w(px(190.))
                                .cursor_pointer()
                                .hover(chip_hover(&t))
                                .tooltip(tooltip("Configure model and API key"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.sync_settings_inputs(cx);
                                    this.ai.update(cx, |ai, cx| ai.toggle_settings(cx));
                                }))
                                .child(
                                    mono(&t)
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(11.))
                                        .text_color(hsla(t.color.text_body))
                                        .child(model_label),
                                ),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(2.))
                    .when(enabled, |actions| {
                        let entity = cx.entity().downgrade();
                        actions.child(icon_button(
                            &t,
                            "ai-settings-toggle",
                            glyph::SETTINGS,
                            if state.settings_open { "Back to chat" } else { "Settings" },
                            move |_, cx| {
                                let _ = entity.update(cx, |this, cx| {
                                    this.sync_settings_inputs(cx);
                                    this.ai.update(cx, |ai, cx| ai.toggle_settings(cx));
                                });
                            },
                        ))
                    })
                    .child({
                        let ai = self.ai.clone();
                        icon_button(&t, "ai-close-btn", glyph::CLOSE, "Close (Esc)", move |_, cx| {
                            ai.update(cx, |ai, cx| ai.set_open(false, cx));
                        })
                    }),
            );

        let panel = popover_surface(&t)
            .id("ai-drawer")
            .role(Role::Dialog)
            .aria_label("Helios AI")
            .key_context("HeliosAi")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_action(move |_: &crate::CloseOverlay, _, cx| {
                cx.stop_propagation();
                ai_esc.update(cx, |ai, cx| ai.handle_escape(cx));
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .w(px(DRAWER_WIDTH))
            .max_w(gpui::relative(0.92))
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(header)
            .map(|panel| {
                if !enabled {
                    panel.child(self.render_disabled(&t, &state, cx))
                } else if state.settings_open {
                    panel.child(self.render_settings(&t, &state, cx))
                } else {
                    panel
                        .when_some(state.pending_approval.as_ref(), |p, approval| {
                            p.child(self.render_consent_card(&t, approval, cx))
                        })
                        .child(self.render_messages(&t, &state, cx))
                        .when_some(state.pending_prompt.as_ref(), |p, prompt| {
                            p.child(
                                div()
                                    .px(px(14.))
                                    .py(px(8.))
                                    .text_size(px(t.type_scale.label))
                                    .text_color(hsla(t.color.text_secondary))
                                    .child(format!(
                                        "Queued ({}): \"{prompt}\" (close drawer to cancel queued prompts)",
                                        state.pending_count
                                    )),
                            )
                        })
                        .child(self.render_input_bar(&t, &state, focused, cx))
                }
            });

        div()
            .id("ai-backdrop")
            .size_full()
            .flex()
            .justify_end()
            .items_stretch()
            .pt(px(m.top_bar_height + 14.))
            .pb(px(m.dock_bottom_margin + m.dock_height + 14.))
            .pr(px(m.margin_x))
            .bg(if translucent { gpui::black().opacity(0.25) } else { hsla(t.color.wallpaper_top) })
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                ai_close.update(cx, |ai, cx| ai.set_open(false, cx));
            })
            .child(panel)
            .into_any_element()
    }
}

/// Lightweight snapshot of `AiState` fields needed during `render` without holding a borrow across `cx`.
struct AiViewSnapshot {
    open: bool,
    status: Option<helios_ipc::ai::AiStatus>,
    config: Option<helios_ipc::ai::AiConfigView>,
    mode: AiMode,
    active_run_id: Option<String>,
    can_start_run: bool,
    reconciling_start: bool,
    refreshing_status: bool,
    messages: Vec<UiMessage>,
    steps: Vec<UiStep>,
    pending_approval: Option<PendingApproval>,
    last_error: Option<String>,
    settings_open: bool,
    status_message: Option<String>,
    core_unavailable: bool,
    busy: bool,
    pending_prompt: Option<SharedString>,
    pending_count: usize,
}

impl AiViewSnapshot {
    fn send_description(&self) -> Option<&'static str> {
        (!self.can_start_run).then_some("Unavailable")
    }

    fn send_label(&self) -> &'static str {
        if self.can_start_run {
            "Send"
        } else if !self.is_enabled() {
            "Unavailable"
        } else if self.reconciling_start {
            "Checking status…"
        } else if self.busy {
            "Working…"
        } else {
            "Starting…"
        }
    }

    fn is_enabled(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.enabled && !s.safe_mode)
    }
}

trait SnapshotExt {
    fn clone_view(&self) -> AiViewSnapshot;
}

impl SnapshotExt for AiState {
    fn clone_view(&self) -> AiViewSnapshot {
        AiViewSnapshot {
            open: self.open,
            status: self.status.clone(),
            config: self.config.clone(),
            mode: self.mode,
            active_run_id: self.active_run_id.clone(),
            can_start_run: self.can_start_run(),
            reconciling_start: self.reconciling_start(),
            refreshing_status: self.refreshing_status(),
            messages: self.messages.clone(),
            steps: self.steps.clone(),
            pending_approval: self.pending_approval.clone(),
            last_error: self.last_error.clone(),
            settings_open: self.settings_open,
            status_message: self.status_message.clone(),
            core_unavailable: self.core_unavailable,
            busy: self.busy,
            pending_prompt: self.pending_prompts.front().cloned(),
            pending_count: self.pending_prompts.len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn send_label_and_accessibility_follow_the_plugin_state() {
        let mut state = AiState::new();
        assert_eq!(state.clone_view().send_label(), "Unavailable");
        assert_eq!(state.clone_view().send_description(), Some("Unavailable"));
        state.status = Some(helios_ipc::ai::AiStatus {
            enabled: true,
            running: true,
            safe_mode: true,
            binary_available: true,
            active_run_id: None,
            provider_model: None,
            mcp_servers: 0,
            error: None,
        });
        assert_eq!(state.clone_view().send_label(), "Unavailable");
        state.status.as_mut().unwrap().safe_mode = false;
        state.busy = true;
        assert_eq!(state.clone_view().send_label(), "Working…");
        state.busy = false;
        assert_eq!(state.clone_view().send_label(), "Send");
        assert_eq!(state.clone_view().send_description(), None);
    }
}
