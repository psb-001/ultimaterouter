//! Virtual Models / Fusion, Token Savers & Privacy/Resilience Guardrails (`views/fusion.rs`).
//!
//! Configures synthetic Vision & Web Search bridges, parallel multi-model Fusion panels,
//! SQLite FTS5 Context Archiving, all 6 Token Saver compression tiers, reversible PII
//! redaction, prompt-injection defense, Anthropic cache anchoring, and 3-layer circuit guardrails.

use rune::{Cursor, El, ScrollSpec, Tx, col, el, row, text};
use rune_kit::{Badge, BadgeVariant, Divider, Field, Kit, Switch, TextInput};
use ur_core::{TokenSaverMode, VirtualModelsConfig};

use crate::components::{
    ButtonSize, StatusTone, kumo_primary_button, kumo_secondary_button, layer_card, section_header,
    status_pill,
};
use crate::state::{AppState, BackendCommand};
use crate::theme::{KumoTokens, motion, tabular, ty};

struct TokenSaverMeta {
    mode: TokenSaverMode,
    title: &'static str,
    savings: &'static str,
    description: &'static str,
    tone: StatusTone,
}

const TOKEN_SAVER_OPTIONS: &[TokenSaverMeta] = &[
    TokenSaverMeta {
        mode: TokenSaverMode::Off,
        title: "Off (Verbatim)",
        savings: "0% reduction",
        description: "Bit-for-bit pass-through with zero prompt rewriting or tool-result pruning.",
        tone: StatusTone::Neutral,
    },
    TokenSaverMeta {
        mode: TokenSaverMode::Lite,
        title: "Lite",
        savings: "~10-18% saved",
        description: "Collapses redundant whitespace, empty code fences, and duplicate boilerplate at full fidelity.",
        tone: StatusTone::Info,
    },
    TokenSaverMeta {
        mode: TokenSaverMode::Rtk,
        title: "RTK (Rust Token Killer)",
        savings: "~25-40% saved",
        description: "Compresses verbose CLI build logs, test output, and git diffs while preserving diagnostics.",
        tone: StatusTone::Brand,
    },
    TokenSaverMeta {
        mode: TokenSaverMode::Caveman,
        title: "Caveman",
        savings: "~45-60% saved",
        description: "Telegraphic prose condensation stripping filler words while keeping code & symbols verbatim.",
        tone: StatusTone::Success,
    },
    TokenSaverMeta {
        mode: TokenSaverMode::CcrTrim,
        title: "CCR Trim",
        savings: "~20-35% saved",
        description: "Claude Code Router sliding-window trimming of stale tool outputs in long agent threads.",
        tone: StatusTone::Info,
    },
    TokenSaverMeta {
        mode: TokenSaverMode::Aggressive,
        title: "Aggressive",
        savings: "~55-75% saved",
        description: "Maximum compaction combining RTK log folding, older tool pruning, and dense context trimming.",
        tone: StatusTone::Warning,
    },
];

/// Render the Fusion, Virtual Models, Token Savers & Guardrails studio view.
pub fn view(s: &AppState, k: &Kit, t: &KumoTokens, _layer: &mut Vec<El>) -> El {
    let vm = &s.config.virtual_models;
    let res = &s.config.resilience;

    let fusion_pill = if vm.fusion_enabled {
        status_pill(k, t, "Fusion Enabled", StatusTone::Success)
    } else {
        status_pill(k, t, "Fusion Paused", StatusTone::Neutral)
    };
    let saver_pill = status_pill(
        k,
        t,
        &format!("Saver: {}", res.token_saver_mode.as_str()),
        if res.token_saver_mode == TokenSaverMode::Off {
            StatusTone::Neutral
        } else {
            StatusTone::Brand
        },
    );

    let header = section_header(
        k,
        t,
        "Fusion, Virtual Models & Guardrails",
        "Synthetic vision & web search bridges, pre-flight token compression, reversible PII vault, and resilience controls.",
        Some(
            row()
                .items_center()
                .gap(8.0)
                .child(fusion_pill)
                .child(saver_pill),
        ),
    );

    let top_grid = row()
        .key("fusion-top-grid")
        .w_full()
        .items_start()
        .gap(16.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(virtual_models_card(s, k, t)),
        )
        .child(col().grow(1.0).min_w(0.0).child(token_savers_card(s, k, t)));

    let bottom_card = guardrails_card(s, k, t);

    let scroll = col()
        .key("fusion-scroll")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .gap(18.0)
        .pb(24.0)
        .child(header)
        .child(top_grid)
        .child(bottom_card);

    col()
        .key("fusion-view")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .child(scroll)
}

fn virtual_models_card(s: &AppState, k: &Kit, t: &KumoTokens) -> El {
    let vm = &s.config.virtual_models;

    let card_header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text("Virtual Models & Fusion Bridges")
                .font(ty::CAPTION_SEMIBOLD)
                .color(t.text_subtle),
        )
        .child(status_pill(
            k,
            t,
            if vm.fusion_enabled {
                "Active"
            } else {
                "Standby"
            },
            if vm.fusion_enabled {
                StatusTone::Success
            } else {
                StatusTone::Neutral
            },
        ));

    let vision_field = Field::new()
        .label("Vision Bridge Model")
        .suffix("Automatically describes image parts when routing to text-only upstreams.")
        .control(
            TextInput::new(&s.vision_bridge_edit)
                .label("Vision bridge model")
                .placeholder("anthropic,claude-sonnet-4-6")
                .width(None)
                .on_edit(|st: &mut AppState| &mut st.vision_bridge_edit)
                .build(k)
                .key("fusion-vision-bridge-input"),
        )
        .build(k);

    let search_provider_field = Field::new()
        .label("Web Search Provider")
        .suffix("Supports perplexity, tavily, brave, exa, or gemini grounding.")
        .control(
            TextInput::new(&s.web_search_provider_edit)
                .label("Web search provider")
                .placeholder("perplexity")
                .width(None)
                .on_edit(|st: &mut AppState| &mut st.web_search_provider_edit)
                .build(k)
                .key("fusion-web-search-provider-input"),
        )
        .build(k);

    let search_key_field = Field::new()
        .label("Web Search API Key")
        .suffix("Encrypted at rest with AES-256-GCM inside the local SQLite store.")
        .control(
            TextInput::new(&s.web_search_key_edit)
                .label("Web search API key")
                .placeholder("Optional override key (leave blank to use env var)")
                .secure()
                .width(None)
                .on_edit(|st: &mut AppState| &mut st.web_search_key_edit)
                .build(k)
                .key("fusion-web-search-key-input"),
        )
        .build(k);

    let fusion_toggle = switch_setting_row(
        k,
        t,
        "fusion-parallel-switch",
        "Parallel Fusion Enabled",
        "Fan out Consensus combos across multiple models and synthesize via the configured judge.",
        vm.fusion_enabled,
        |st: &mut AppState| {
            st.config.virtual_models.fusion_enabled = !st.config.virtual_models.fusion_enabled;
        },
    );

    let archive_toggle = switch_setting_row(
        k,
        t,
        "fusion-archive-switch",
        "Context Archive FTS5 Enabled",
        "Persist searchable assistant summaries into local SQLite FTS5 BM25 tables.",
        vm.context_archive_enabled,
        |st: &mut AppState| {
            st.config.virtual_models.context_archive_enabled =
                !st.config.virtual_models.context_archive_enabled;
        },
    );

    let footer = row()
        .w_full()
        .items_center()
        .justify_between()
        .pt(4.0)
        .child(
            text("Persists to UltimateConfig.virtual_models")
                .font(ty::CAPTION)
                .color(t.text_subtle),
        )
        .child(kumo_primary_button(
            k,
            t,
            "fusion-save-virtual-models-btn",
            "Save Virtual Models",
            ButtonSize::Base,
            |st: &mut AppState| {
                let next = VirtualModelsConfig {
                    vision_bridge_model: trimmed_opt(&st.vision_bridge_edit.text),
                    web_search_provider: trimmed_opt(&st.web_search_provider_edit.text),
                    web_search_api_key: trimmed_opt(&st.web_search_key_edit.text),
                    fusion_enabled: st.config.virtual_models.fusion_enabled,
                    context_archive_enabled: st.config.virtual_models.context_archive_enabled,
                };
                st.config.virtual_models = next.clone();
                st.send_cmd(BackendCommand::SaveVirtualModels(next));
                st.push_toast(
                    "Virtual models saved",
                    Some(
                        "Updated Vision Bridge, Web Search, Fusion, and FTS5 Archive.".to_string(),
                    ),
                    StatusTone::Success,
                );
            },
        ));

    let body = col()
        .w_full()
        .gap(14.0)
        .child(vision_field)
        .child(crate::components::target_effort(
            k,
            t,
            "vision-effort",
            &s.vision_bridge_edit.text,
            |st| &mut st.vision_bridge_edit,
        ))
        .child(search_provider_field)
        .child(search_key_field)
        .child(Divider::horizontal().build(k))
        .child(fusion_toggle)
        .child(archive_toggle)
        .child(footer);

    layer_card(t, Some(card_header), body)
}

fn token_savers_card(s: &AppState, k: &Kit, t: &KumoTokens) -> El {
    let active_mode = s.config.resilience.token_saver_mode;

    let card_header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text("Token Savers & Context Compression")
                .font(ty::CAPTION_SEMIBOLD)
                .color(t.text_subtle),
        )
        .child(
            Badge::new(active_mode.as_str())
                .mono()
                .variant(BadgeVariant::Accent)
                .build(k),
        );

    let mut list = col()
        .key("fusion-token-saver-list")
        .role("radiogroup")
        .label("Token saver compression mode")
        .w_full()
        .gap(8.0);
    for meta in TOKEN_SAVER_OPTIONS {
        let selected = meta.mode == active_mode;
        let mode = meta.mode;
        let bg = if selected { t.brand_tint } else { t.elevated };
        let border = if selected { t.brand } else { t.hairline };

        let radio_dot = row()
            .size(16.0, 16.0)
            .radius(999.0)
            .border(
                if selected { 5.0 } else { 1.5 },
                if selected { t.brand } else { t.interact },
            )
            .fill(t.base);

        let card = row()
            .key(format!("token-saver-{}", mode.as_str()))
            .role("radio")
            .checked(selected)
            .focusable(true)
            .w_full()
            .px(12.0)
            .py(10.0)
            .items_start()
            .gap(10.0)
            .radius(k.radius.md)
            .continuous_corners()
            .fill(bg)
            .hover_fill(if selected { t.brand_tint } else { t.tint })
            .press_fill(if selected { t.brand_tint } else { t.fill })
            .border(1.0, border)
            .cursor(Cursor::Pointer)
            .hover_motion(motion::INSTANT, motion::HOVER_EXIT)
            .press_motion(motion::INSTANT, motion::SNAP)
            .focus_ring(2.0, 2.0, t.brand)
            .on_press(move |st: &mut AppState, tx: &mut Tx| {
                tx.instant();
                st.config.resilience.token_saver_mode = mode;
            })
            .child(row().pt(2.0).child(radio_dot))
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(3.0)
                    .child(
                        row()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap(8.0)
                            .child(
                                text(meta.title)
                                    .font(ty::SECONDARY_SEMIBOLD)
                                    .color(if selected {
                                        t.brand_text
                                    } else {
                                        t.text_strong
                                    })
                                    .truncate(),
                            )
                            .child(status_pill(k, t, meta.savings, meta.tone)),
                    )
                    .child(
                        text(meta.description)
                            .font(ty::CAPTION)
                            .color(t.text_subtle)
                            .wrap()
                            .w_full(),
                    ),
            );

        list = list.child(card);
    }

    let footer = row()
        .w_full()
        .items_center()
        .justify_between()
        .pt(4.0)
        .child(
            text("Applies pre-flight before upstream translation")
                .font(ty::CAPTION)
                .color(t.text_subtle),
        )
        .child(kumo_secondary_button(
            k,
            t,
            "fusion-apply-saver-btn",
            "Apply Compression Mode",
            ButtonSize::Sm,
            |st: &mut AppState| {
                let res = st.config.resilience.clone();
                let mode_name = res.token_saver_mode.as_str();
                st.send_cmd(BackendCommand::SaveResilience(res));
                st.push_toast(
                    "Token saver updated",
                    Some(format!("Active compression mode set to '{mode_name}'.")),
                    StatusTone::Success,
                );
            },
        ));

    let body = col()
        .w_full()
        .gap(12.0)
        .child(
            text("Choose a compression tier balancing token budget savings against verbatim tool output fidelity.")
                .font(ty::SECONDARY)
                .color(t.text_subtle)
                .wrap()
                .w_full(),
        )
        .child(list)
        .child(footer);

    layer_card(t, Some(card_header), body)
}

fn guardrails_card(s: &AppState, k: &Kit, t: &KumoTokens) -> El {
    let res = &s.config.resilience;

    let card_header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text("Resilience, Caching & Security Guardrails")
                .font(ty::CAPTION_SEMIBOLD)
                .color(t.text_subtle),
        )
        .child(status_pill(
            k,
            t,
            "3-Layer Circuit Protection",
            StatusTone::Success,
        ));

    let toggles_row_1 = row()
        .w_full()
        .items_start()
        .gap(12.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(guardrail_tile(
                    k,
                    t,
                    "guardrail-pii-switch",
                    "PII Redaction Vault (Reversible SSE Detokenizer)",
                    "Scrubs secrets, emails, and tokens before upstream dispatch and restores them live inside SSE streams.",
                    res.pii_redaction_enabled,
                    |st: &mut AppState| {
                        st.config.resilience.pii_redaction_enabled =
                            !st.config.resilience.pii_redaction_enabled;
                    },
                )),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(guardrail_tile(
                    k,
                    t,
                    "guardrail-injection-switch",
                    "Prompt-Injection Guard",
                    "Inspects untrusted tool outputs and external snippets for jailbreak and instruction-override vectors.",
                    res.prompt_injection_guard,
                    |st: &mut AppState| {
                        st.config.resilience.prompt_injection_guard =
                            !st.config.resilience.prompt_injection_guard;
                    },
                )),
        );

    let toggles_row_2 = row()
        .w_full()
        .items_start()
        .gap(12.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(guardrail_tile(
                    k,
                    t,
                    "guardrail-cache-anchor-switch",
                    "Anthropic 4-Marker Cache Control Anchoring",
                    "Automatically stabilizes ephemeral cache_control breakpoints across system, tools, and conversation prefix.",
                    res.cache_control_anchoring,
                    |st: &mut AppState| {
                        st.config.resilience.cache_control_anchoring =
                            !st.config.resilience.cache_control_anchoring;
                    },
                )),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(guardrail_tile(
                    k,
                    t,
                    "guardrail-empty-stream-switch",
                    "Empty-Stream Auto-Retry",
                    "Detects zero-delta upstream SSE streams and transparently retries the next healthy candidate.",
                    res.empty_stream_retry,
                    |st: &mut AppState| {
                        st.config.resilience.empty_stream_retry =
                            !st.config.resilience.empty_stream_retry;
                    },
                )),
        );

    let metrics_row = row()
        .key("fusion-cb-metrics")
        .w_full()
        .gap(10.0)
        .child(cb_metric_tile(
            k,
            t,
            "Failure Threshold",
            format!("{} failures", res.circuit_breaker_failure_threshold),
            "Consecutive errors to trip Open",
        ))
        .child(cb_metric_tile(
            k,
            t,
            "Circuit Reset Window",
            format!("{}s", res.circuit_breaker_reset_secs),
            "Open -> HalfOpen recovery probe",
        ))
        .child(cb_metric_tile(
            k,
            t,
            "Cooldown Base",
            format!("{}s", res.cooldown_base_secs),
            "Initial 429 exponential backoff",
        ))
        .child(cb_metric_tile(
            k,
            t,
            "Cooldown Max",
            format!("{}s", res.cooldown_max_secs),
            "Upper bound on account lockout",
        ));

    let footer = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(12.0)
        .pt(4.0)
        .child(
            text("Circuit thresholds and cooldown timers can also be tuned in Settings -> Live config.json Editor.")
                .font(ty::CAPTION)
                .color(t.text_subtle)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .child(kumo_primary_button(
            k,
            t,
            "fusion-save-guardrails-btn",
            "Save Guardrails",
            ButtonSize::Base,
            |st: &mut AppState| {
                let res = st.config.resilience.clone();
                st.send_cmd(BackendCommand::SaveResilience(res));
                st.push_toast(
                    "Guardrails & resilience saved",
                    Some("Live gateway middleware updated atomically.".to_string()),
                    StatusTone::Success,
                );
            },
        ));

    let body = col()
        .w_full()
        .gap(14.0)
        .child(toggles_row_1)
        .child(toggles_row_2)
        .child(Divider::horizontal().build(k))
        .child(
            text("Circuit Breaker & Cooldown Policy")
                .font(ty::CAPTION_SEMIBOLD)
                .color(t.text_default),
        )
        .child(metrics_row)
        .child(footer);

    layer_card(t, Some(card_header), body)
}

fn switch_setting_row(
    k: &Kit,
    t: &KumoTokens,
    key: &'static str,
    title: &'static str,
    description: &'static str,
    checked: bool,
    on_toggle: impl Fn(&mut AppState) + 'static,
) -> El {
    row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(12.0)
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(text(title).font(ty::SECONDARY_MEDIUM).color(t.text_strong))
                .child(
                    text(description)
                        .font(ty::CAPTION)
                        .color(t.text_subtle)
                        .wrap()
                        .w_full(),
                ),
        )
        .child(
            Switch::new(checked)
                .key(key)
                .label(title)
                .hide_label()
                .track_on_color(t.brand)
                .on_toggle(on_toggle)
                .build(k)
                .min_h(24.0),
        )
}

fn guardrail_tile(
    k: &Kit,
    t: &KumoTokens,
    key: &'static str,
    title: &'static str,
    description: &'static str,
    checked: bool,
    on_toggle: impl Fn(&mut AppState) + 'static,
) -> El {
    row()
        .w_full()
        .padding(12.0)
        .radius(k.radius.md)
        .continuous_corners()
        .fill(t.elevated)
        .border(
            1.0,
            if checked {
                t.brand.alpha(0.32)
            } else {
                t.hairline
            },
        )
        .items_start()
        .justify_between()
        .gap(12.0)
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(4.0)
                .child(
                    row()
                        .items_center()
                        .gap(6.0)
                        .child(el().size(6.0, 6.0).radius(999.0).fill(if checked {
                            t.success
                        } else {
                            t.text_inactive
                        }))
                        .child(
                            text(title)
                                .font(ty::SECONDARY_SEMIBOLD)
                                .color(t.text_strong)
                                .wrap()
                                .shrink()
                                .min_w(0.0),
                        ),
                )
                .child(
                    text(description)
                        .font(ty::CAPTION)
                        .color(t.text_subtle)
                        .wrap()
                        .w_full(),
                ),
        )
        .child(
            row().pt(2.0).child(
                Switch::new(checked)
                    .key(key)
                    .label(title)
                    .hide_label()
                    .track_on_color(t.brand)
                    .on_toggle(on_toggle)
                    .build(k)
                    .min_h(24.0),
            ),
        )
}

fn cb_metric_tile(k: &Kit, t: &KumoTokens, label: &str, value: String, caption: &str) -> El {
    col()
        .grow(1.0)
        .min_w(0.0)
        .padding(12.0)
        .gap(4.0)
        .radius(k.radius.md)
        .continuous_corners()
        .fill(t.elevated)
        .border(1.0, t.hairline)
        .child(
            text(label)
                .font(ty::CAPTION_MEDIUM)
                .color(t.text_subtle)
                .truncate(),
        )
        .child(
            text(value)
                .font(tabular(ty::H3))
                .color(t.text_strong)
                .single_line(),
        )
        .child(
            text(caption)
                .font(ty::CAPTION)
                .color(t.text_placeholder)
                .truncate(),
        )
}

fn trimmed_opt(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{kumo_kit, kumo_tokens};
    use rune::{Cx, Env, Runtime};

    #[test]
    fn fusion_view_renders_all_token_savers_and_toggles_guardrails() {
        for dark in [false, true] {
            let state = AppState::demo_seeded();
            let mut rt = Runtime::new(
                state,
                |s: &AppState, cx: &mut Cx<AppState>| {
                    let dark = s.is_dark(cx.env().system_dark);
                    let k = kumo_kit(dark);
                    let t = kumo_tokens(dark);
                    let mut layer = Vec::new();
                    let body = view(s, k, &t, &mut layer);
                    let mut root = el().w_full().h_full().child(body);
                    for ov in layer {
                        root = root.child(ov);
                    }
                    root
                },
                (1280.0, 900.0),
                Env::new(dark, 2.0),
            );
            rt.frame(0.0);
            assert!(
                rt.duplicate_keys().is_empty(),
                "duplicate keys: {:?}",
                rt.duplicate_keys()
            );

            rt.click("token-saver-caveman");
            assert_eq!(
                rt.state.config.resilience.token_saver_mode,
                TokenSaverMode::Caveman
            );

            let prev_pii = rt.state.config.resilience.pii_redaction_enabled;
            rt.click("guardrail-pii-switch");
            assert_eq!(rt.state.config.resilience.pii_redaction_enabled, !prev_pii);
        }
    }
}
