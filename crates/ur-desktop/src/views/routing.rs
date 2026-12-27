//! CCR Scenarios, Composable Rules & Live Route Simulator view (`NavPage::Routing`)
//! for Ultimate Router (`ur-desktop`).
//!
//! Combines three tightly integrated routing surfaces in Cloudflare Kumo + Emil Kowalski craft:
//! - **CCR Scenario Routing Matrix**: Editable inputs for `Default`, `Think`, `Background`,
//!   `Long Context`, `Long Context Threshold`, `Web Search`, `Image`, plus `<CCR-SUBAGENT-MODEL>`
//!   tag extraction toggle and instant save
//! - **Interactive Live Route Simulator**: Quick scenario preset chips, model (with thinking
//!   suffixes like `claude-opus-4-6(high)` or combos), token override, prompt `TextArea`, 5 signal
//!   toggles, instant synchronous `RoutingEngine::simulate` preview, and a numbered Decision Trace
//! - **Composable `Router.rules[]`**: Priority-ordered rules with match-kind badges
//!   (`Condition` / `ModelPrefix` / `Script`), match summaries, target & fallback chains, rewrite
//!   indicators, enable/disable toggle, delete action, and inline Quick-Add rule bar

use rune::{Cursor, El, ScrollSpec, Tx, col, icon, row, text};
use rune_kit::{Field, Kit, ScrollBar, Switch, TextArea, TextInput, glyphs};
use ur_core::{RoutingRule, RuleCondition, RuleMatchKind, RuleOperator};

use crate::components::{
    ButtonSize, StatusTone, empty_state, kumo_ghost_button, kumo_primary_button,
    kumo_secondary_button, layer_card, provider_icon_el, section_header, status_pill,
};
use crate::state::{AppState, BackendCommand, NavPage, SimulatedRouteView};
use crate::theme::{KumoTokens, motion, tabular, ty};

/// Render the Routing Scenarios, Live Simulator & Composable Rules view.
pub fn view(s: &AppState, k: &Kit, t: &KumoTokens, _layer: &mut Vec<El>) -> El {
    let top_split = row()
        .key("routing-top-split")
        .w_full()
        .gap(16.0)
        .items_start()
        .child(
            col()
                .key("routing-scenarios-col")
                .grow(1.0)
                .min_w(0.0)
                .child(build_scenarios_card(s, k, t)),
        )
        .child(
            col()
                .key("routing-simulator-col")
                .grow(1.08)
                .min_w(0.0)
                .child(build_simulator_card(s, k, t)),
        );

    let content = col()
        .key("routing-content")
        .w_full()
        .gap(20.0)
        .px(24.0)
        .py(22.0)
        .child(build_header(s, k, t))
        .child(top_split)
        .child(build_rules_card(s, k, t));

    col()
        .key("view-routing")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(
            col()
                .key("routing-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(content)
                .scroll_bar(k),
        )
}

// ── 1. Page Header ─────────────────────────────────────────────────────────────

fn build_header(s: &AppState, k: &Kit, t: &KumoTokens) -> El {
    let active_rules = s.config.rules.iter().filter(|r| r.enabled).count();
    let rules_badge = format!(
        "{active_rules} active {}",
        if active_rules == 1 { "rule" } else { "rules" }
    );

    let subagent_pill = status_pill(
        k,
        t,
        if s.config.scenarios.subagent_tag_enabled {
            "Subagent Tags On"
        } else {
            "Subagent Tags Off"
        },
        if s.config.scenarios.subagent_tag_enabled {
            StatusTone::Success
        } else {
            StatusTone::Neutral
        },
    );

    let trailing = row()
        .key("routing-header-actions")
        .items_center()
        .gap(8.0)
        .child(status_pill(k, t, &rules_badge, StatusTone::Info))
        .child(subagent_pill)
        .child(kumo_secondary_button(
            k,
            t,
            "routing-header-sim-btn",
            "Run Simulation",
            ButtonSize::Base,
            |st: &mut AppState| {
                st.run_local_simulation();
                let input = st.route_sim.to_route_input();
                st.send_cmd(BackendCommand::SimulateRoute(input));
            },
        ));

    section_header(
        k,
        t,
        NavPage::Routing.title(),
        NavPage::Routing.subtitle(),
        Some(trailing),
    )
}

// ── 2. CCR Scenario Routing Matrix ─────────────────────────────────────────────

fn build_scenarios_card(s: &AppState, k: &Kit, t: &KumoTokens) -> El {
    let header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            row()
                .items_center()
                .gap(8.0)
                .min_w(0.0)
                .shrink()
                .child(
                    text("CCR Scenario Routing")
                        .font(ty::SECONDARY_SEMIBOLD)
                        .color(t.text_strong)
                        .single_line(),
                )
                .child(
                    text("provider,model or combo:name")
                        .font(ty::MONO_SM)
                        .color(t.text_subtle)
                        .single_line(),
                ),
        )
        .child(kumo_ghost_button(
            k,
            t,
            "routing-scenarios-reset-btn",
            "Revert",
            ButtonSize::Sm,
            |st: &mut AppState, tx: &mut Tx| {
                tx.instant();
                st.sync_scenario_edits();
                st.run_local_simulation();
            },
        ));

    let default_field = Field::new()
        .label("Default")
        .suffix("Fallback target when no rule or specialized scenario triggers.")
        .control(
            TextInput::new(&s.scenario_default_edit)
                .label("Default Scenario")
                .placeholder("combo:coding-flagship or anthropic,claude-sonnet-4-6")
                .width(None)
                .on_edit(|st: &mut AppState| &mut st.scenario_default_edit)
                .build(k)
                .key("scenario-input-default"),
        )
        .build(k)
        .key("scenario-field-default");

    let think_field = Field::new()
        .label("Think (Reasoning)")
        .suffix("Matched when thinking/reasoning is requested or suffix like (high) is present.")
        .control(
            TextInput::new(&s.scenario_think_edit)
                .label("Think Scenario")
                .placeholder("anthropic,claude-opus-4-6(high)")
                .width(None)
                .on_edit(|st: &mut AppState| &mut st.scenario_think_edit)
                .build(k)
                .key("scenario-input-think"),
        )
        .build(k)
        .key("scenario-field-think");

    let background_field = Field::new()
        .label("Background")
        .suffix("Fast, low-cost route for background classification, titles, and haiku tasks.")
        .control(
            TextInput::new(&s.scenario_background_edit)
                .label("Background Scenario")
                .placeholder("groq,llama-3.3-70b-versatile")
                .width(None)
                .on_edit(|st: &mut AppState| &mut st.scenario_background_edit)
                .build(k)
                .key("scenario-input-background"),
        )
        .build(k)
        .key("scenario-field-background");

    let long_ctx_row = row()
        .key("scenario-long-ctx-row")
        .w_full()
        .gap(10.0)
        .items_start()
        .child(
            col()
                .key("scenario-long-ctx-target-col")
                .grow(1.45)
                .min_w(0.0)
                .child(
                    Field::new()
                        .label("Long Context")
                        .suffix("Triggered above the token threshold.")
                        .control(
                            TextInput::new(&s.scenario_long_ctx_edit)
                                .label("Long Context Scenario")
                                .placeholder("gemini,gemini-2.5-pro")
                                .width(None)
                                .on_edit(|st: &mut AppState| &mut st.scenario_long_ctx_edit)
                                .build(k)
                                .key("scenario-input-long-ctx"),
                        )
                        .build(k)
                        .key("scenario-field-long-ctx"),
                ),
        )
        .child(
            col()
                .key("scenario-long-ctx-thresh-col")
                .grow(0.75)
                .min_w(0.0)
                .child(
                    Field::new()
                        .label("Threshold (tokens)")
                        .suffix("Default: 60,000")
                        .control(
                            TextInput::new(&s.scenario_threshold_edit)
                                .label("Long Context Threshold")
                                .placeholder("60000")
                                .width(None)
                                .on_edit(|st: &mut AppState| &mut st.scenario_threshold_edit)
                                .build(k)
                                .key("scenario-input-threshold"),
                        )
                        .build(k)
                        .key("scenario-field-threshold"),
                ),
        );

    let media_row = row()
        .key("scenario-web-image-row")
        .w_full()
        .gap(10.0)
        .items_start()
        .child(
            col().key("scenario-web-col").grow(1.0).min_w(0.0).child(
                Field::new()
                    .label("Web Search")
                    .control(
                        TextInput::new(&s.scenario_web_search_edit)
                            .label("Web Search Scenario")
                            .placeholder("gemini,gemini-2.5-flash")
                            .width(None)
                            .on_edit(|st: &mut AppState| &mut st.scenario_web_search_edit)
                            .build(k)
                            .key("scenario-input-web-search"),
                    )
                    .build(k)
                    .key("scenario-field-web-search"),
            ),
        )
        .child(
            col().key("scenario-image-col").grow(1.0).min_w(0.0).child(
                Field::new()
                    .label("Image / Vision")
                    .control(
                        TextInput::new(&s.scenario_image_edit)
                            .label("Image Scenario")
                            .placeholder("anthropic,claude-sonnet-4-6")
                            .width(None)
                            .on_edit(|st: &mut AppState| &mut st.scenario_image_edit)
                            .build(k)
                            .key("scenario-input-image"),
                    )
                    .build(k)
                    .key("scenario-field-image"),
            ),
        );

    let subagent_toggle = row()
        .key("scenario-subagent-toggle-row")
        .w_full()
        .items_center()
        .justify_between()
        .gap(12.0)
        .padding(12.0)
        .radius(k.radius.md)
        .continuous_corners()
        .fill(t.recessed)
        .border(1.0, t.hairline)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text("<CCR-SUBAGENT-MODEL> Tag Extraction")
                        .font(ty::SECONDARY_MEDIUM)
                        .color(t.text_strong)
                        .single_line(),
                )
                .child(
                    text("Honor inline subagent model tags embedded in Claude Code system or user prompts.")
                        .font(ty::CAPTION)
                        .color(t.text_subtle)
                        .wrap(),
                ),
        )
        .child(
            Switch::new(s.config.scenarios.subagent_tag_enabled)
                .key("scenario-subagent-switch")
                .label("Enable subagent tag extraction")
                .hide_label()
                .flat()
                .track_on_color(t.brand)
                .on_toggle(|st: &mut AppState| {
                    st.config.scenarios.subagent_tag_enabled =
                        !st.config.scenarios.subagent_tag_enabled;
                    st.run_local_simulation();
                })
                .build(k)
                .min_h(24.0),
        );

    let save_bar = row()
        .key("scenario-save-bar")
        .w_full()
        .items_center()
        .justify_between()
        .gap(10.0)
        .pt(8.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.hairline)
        .child(
            text("Changes apply live to the gateway without restarting.")
                .font(ty::CAPTION)
                .color(t.text_subtle)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(kumo_primary_button(
            k,
            t,
            "routing-save-scenarios-btn",
            "Save Scenarios",
            ButtonSize::Base,
            |st: &mut AppState| {
                let updated = st.scenarios_from_edits();
                st.config.scenarios = updated.clone();
                st.send_cmd(BackendCommand::SaveScenarios(updated));
                st.run_local_simulation();
                st.push_toast(
                    "Scenarios saved",
                    Some("Live scenario routing table updated".to_string()),
                    StatusTone::Success,
                );
            },
        ));

    let body = col()
        .w_full()
        .gap(12.0)
        .child(default_field)
        .child(think_field)
        .child(background_field)
        .child(long_ctx_row)
        .child(media_row)
        .child(subagent_toggle)
        .child(save_bar);

    layer_card(t, Some(header), body).key("routing-scenarios-card")
}

// ── 3. Interactive Live Route Simulator ────────────────────────────────────────

fn build_simulator_card(s: &AppState, k: &Kit, t: &KumoTokens) -> El {
    let header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text("Live Route Simulator")
                .font(ty::SECONDARY_SEMIBOLD)
                .color(t.text_strong)
                .single_line(),
        )
        .child(status_pill(k, t, "Instant Preview", StatusTone::Brand));

    let first_combo_ref = s
        .config
        .combos
        .first()
        .map(|c| c.name.clone())
        .unwrap_or_else(|| "coding-flagship".to_string());

    let presets_row = row()
        .key("routing-sim-presets")
        .w_full()
        .items_center()
        .gap(6.0)
        .flex_wrap()
        .child(
            text("Presets:")
                .font(ty::CAPTION_MEDIUM)
                .color(t.text_subtle)
                .single_line(),
        )
        .child(sim_preset_chip(
            t,
            "sim-preset-long",
            "Long 80k",
            |st: &mut AppState, tx: &mut Tx| {
                tx.instant();
                st.route_sim.model_edit.replace_text("claude-sonnet-4-6");
                st.route_sim.tokens_edit.replace_text("80000");
                st.route_sim.prompt_edit.replace_text(
                    "Audit the entire monorepo call graph and summarize cross-crate invariants.",
                );
                st.route_sim.has_images = false;
                st.route_sim.has_tools = false;
                st.route_sim.has_thinking = false;
                st.route_sim.is_web_search = false;
                st.route_sim.is_background = false;
                st.run_local_simulation();
            },
        ))
        .child(sim_preset_chip(
            t,
            "sim-preset-think",
            "Think(high)",
            |st: &mut AppState, tx: &mut Tx| {
                tx.instant();
                st.route_sim
                    .model_edit
                    .replace_text("claude-opus-4-6(high)");
                st.route_sim.tokens_edit.replace_text("12400");
                st.route_sim.prompt_edit.replace_text(
                    "Design a lock-free token bucket limiter with strict fairness guarantees.",
                );
                st.route_sim.has_images = false;
                st.route_sim.has_tools = true;
                st.route_sim.has_thinking = true;
                st.route_sim.is_web_search = false;
                st.route_sim.is_background = false;
                st.run_local_simulation();
            },
        ))
        .child(sim_preset_chip(
            t,
            "sim-preset-subagent",
            "Subagent Tag",
            |st: &mut AppState, tx: &mut Tx| {
                tx.instant();
                st.route_sim.model_edit.replace_text("claude-sonnet-4-6");
                st.route_sim.tokens_edit.replace_text("4200");
                st.route_sim.prompt_edit.replace_text(
                    "<CCR-SUBAGENT-MODEL>deepseek,deepseek-reasoner</CCR-SUBAGENT-MODEL> Inspect failing integration tests and explain the root cause.",
                );
                st.route_sim.has_images = false;
                st.route_sim.has_tools = false;
                st.route_sim.has_thinking = false;
                st.route_sim.is_web_search = false;
                st.route_sim.is_background = false;
                st.run_local_simulation();
            },
        ))
        .child(sim_preset_chip(
            t,
            "sim-preset-combo",
            "Combo",
            move |st: &mut AppState, tx: &mut Tx| {
                tx.instant();
                st.route_sim
                    .model_edit
                    .replace_text(first_combo_ref.clone());
                st.route_sim.tokens_edit.replace_text("6400");
                st.route_sim.prompt_edit.replace_text(
                    "Implement streaming OpenAI Responses to Anthropic Messages SSE translation.",
                );
                st.route_sim.has_images = false;
                st.route_sim.has_tools = true;
                st.route_sim.has_thinking = false;
                st.route_sim.is_web_search = false;
                st.route_sim.is_background = false;
                st.run_local_simulation();
            },
        ));

    let model_tokens_row = row()
        .key("sim-model-tokens-row")
        .w_full()
        .gap(10.0)
        .items_start()
        .child(
            col()
                .key("sim-model-col")
                .grow(1.5)
                .min_w(0.0)
                .child(
                    Field::new()
                        .label("Requested Model / Combo")
                        .control(
                            TextInput::new(&s.route_sim.model_edit)
                                .label("Requested Model")
                                .placeholder("claude-opus-4-6(high) or coding-flagship")
                                .width(None)
                                .on_edit(|st: &mut AppState| &mut st.route_sim.model_edit)
                                .build(k)
                                .key("sim-input-model"),
                        )
                        .build(k)
                        .key("sim-field-model"),
                )
                .child(crate::components::target_effort(
                    k,
                    t,
                    "sim-effort",
                    &s.route_sim.model_edit.text,
                    |st| &mut st.route_sim.model_edit,
                )),
        )
        .child(
            col().key("sim-tokens-col").grow(0.7).min_w(0.0).child(
                Field::new()
                    .label("Tokens")
                    .control(
                        TextInput::new(&s.route_sim.tokens_edit)
                            .label("Estimated Input Tokens")
                            .placeholder("Auto")
                            .width(None)
                            .on_edit(|st: &mut AppState| &mut st.route_sim.tokens_edit)
                            .build(k)
                            .key("sim-input-tokens"),
                    )
                    .build(k)
                    .key("sim-field-tokens"),
            ),
        );

    let prompt_field = Field::new()
        .label("Prompt Preview")
        .control(
            TextArea::new(&s.route_sim.prompt_edit)
                .label("Prompt Preview")
                .placeholder("Enter sample prompt or <CCR-SUBAGENT-MODEL>provider,model</CCR-SUBAGENT-MODEL>…")
                .rows(3)
                .width(None)
                .return_inserts_newline(true)
                .on_edit(|st: &mut AppState| &mut st.route_sim.prompt_edit)
                .build(k)
                .key("sim-input-prompt"),
        )
        .build(k)
        .key("sim-field-prompt");

    let signal_switches = row()
        .key("sim-signals-row")
        .w_full()
        .flex_wrap()
        .gap(12.0)
        .px(12.0)
        .py(9.0)
        .radius(k.radius.md)
        .continuous_corners()
        .fill(t.recessed)
        .border(1.0, t.hairline)
        .child(sim_signal_switch(
            k,
            t,
            "sim-sw-images",
            "Images",
            s.route_sim.has_images,
            |st: &mut AppState| {
                st.route_sim.has_images = !st.route_sim.has_images;
                st.run_local_simulation();
            },
        ))
        .child(sim_signal_switch(
            k,
            t,
            "sim-sw-tools",
            "Tools",
            s.route_sim.has_tools,
            |st: &mut AppState| {
                st.route_sim.has_tools = !st.route_sim.has_tools;
                st.run_local_simulation();
            },
        ))
        .child(sim_signal_switch(
            k,
            t,
            "sim-sw-thinking",
            "Thinking",
            s.route_sim.has_thinking,
            |st: &mut AppState| {
                st.route_sim.has_thinking = !st.route_sim.has_thinking;
                st.run_local_simulation();
            },
        ))
        .child(sim_signal_switch(
            k,
            t,
            "sim-sw-web",
            "Web Search",
            s.route_sim.is_web_search,
            |st: &mut AppState| {
                st.route_sim.is_web_search = !st.route_sim.is_web_search;
                st.run_local_simulation();
            },
        ))
        .child(sim_signal_switch(
            k,
            t,
            "sim-sw-bg",
            "Background",
            s.route_sim.is_background,
            |st: &mut AppState| {
                st.route_sim.is_background = !st.route_sim.is_background;
                st.run_local_simulation();
            },
        ));

    let sim_action_row = row()
        .key("sim-action-row")
        .w_full()
        .items_center()
        .justify_between()
        .gap(10.0)
        .child(kumo_primary_button(
            k,
            t,
            "routing-simulate-btn",
            "Simulate Route",
            ButtonSize::Base,
            |st: &mut AppState, tx: &mut Tx| {
                tx.instant();
                st.run_local_simulation();
                let input = st.route_sim.to_route_input();
                st.send_cmd(BackendCommand::SimulateRoute(input));
            },
        ))
        .child(
            text("Evaluates rules → combos → CCR scenarios locally")
                .font(ty::CAPTION)
                .color(t.text_subtle)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );

    let trace_panel = build_decision_trace_panel(k, t, s.route_sim.last_decision.as_ref());

    let body = col()
        .w_full()
        .gap(12.0)
        .child(presets_row)
        .child(model_tokens_row)
        .child(prompt_field)
        .child(signal_switches)
        .child(sim_action_row)
        .child(trace_panel);

    layer_card(t, Some(header), body).key("routing-simulator-card")
}

fn sim_preset_chip<M>(
    t: &KumoTokens,
    key: &'static str,
    label: &str,
    on_press: impl rune::IntoPressHandler<M>,
) -> El {
    row()
        .key(key)
        .role("button")
        .h(26.0)
        .px(9.0)
        .center()
        .radius(999.0)
        .fill(t.control)
        .hover_fill(t.tint)
        .press_fill(t.fill)
        .border(1.0, t.line)
        .cursor(Cursor::Pointer)
        .press_scale(motion::PRESS_SCALE)
        .hover_motion(motion::INSTANT, motion::HOVER_EXIT)
        .press_motion(motion::INSTANT, motion::SNAP)
        .on_press(on_press)
        .child(
            text(label)
                .font(ty::CAPTION_MEDIUM)
                .color(t.text_default)
                .single_line(),
        )
}

fn sim_signal_switch(
    k: &Kit,
    t: &KumoTokens,
    key: &'static str,
    label: &str,
    checked: bool,
    on_toggle: impl Fn(&mut AppState) + 'static,
) -> El {
    row()
        .key(format!("{key}-wrap"))
        .items_center()
        .gap(6.0)
        .child(
            Switch::new(checked)
                .key(key)
                .label(label)
                .hide_label()
                .flat()
                .track_on_color(t.brand)
                .on_toggle(on_toggle)
                .build(k)
                .min_h(24.0),
        )
        .child(
            text(label)
                .font(ty::CAPTION_MEDIUM)
                .color(if checked {
                    t.text_strong
                } else {
                    t.text_subtle
                })
                .single_line(),
        )
}

fn build_decision_trace_panel(
    k: &Kit,
    t: &KumoTokens,
    decision: Option<&SimulatedRouteView>,
) -> El {
    let Some(dec) = decision else {
        return col()
            .key("sim-trace-empty")
            .w_full()
            .padding(14.0)
            .radius(k.radius.md)
            .continuous_corners()
            .fill(t.recessed)
            .border(1.0, t.hairline)
            .child(
                text("Click Simulate Route or pick a quick preset to inspect the resolved provider, target model, and step-by-step evaluation trace.")
                    .font(ty::SECONDARY)
                    .color(t.text_subtle)
                    .wrap(),
            );
    };

    let mut badges = row().items_center().flex_wrap().gap(6.0).child(status_pill(
        k,
        t,
        &format!("scenario: {}", dec.scenario),
        StatusTone::Info,
    ));

    if let Some(rule) = &dec.matched_rule {
        badges = badges.child(status_pill(
            k,
            t,
            &format!("rule: {rule}"),
            StatusTone::Orange,
        ));
    }

    if let Some(combo) = &dec.combo_name {
        badges = badges.child(status_pill(
            k,
            t,
            &format!("combo: {combo}"),
            StatusTone::Success,
        ));
    }

    if let Some(thinking) = &dec.thinking_summary {
        badges = badges.child(status_pill(
            k,
            t,
            &format!("thinking: {thinking}"),
            StatusTone::Brand,
        ));
    }

    let resolved_header = row()
        .key("sim-trace-resolved-header")
        .w_full()
        .items_center()
        .justify_between()
        .gap(10.0)
        .pb(10.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.hairline)
        .child(
            row()
                .items_center()
                .gap(10.0)
                .grow(1.0)
                .min_w(0.0)
                .child(provider_icon_el(
                    k,
                    t,
                    &dec.provider_id,
                    &dec.provider_id,
                    34.0,
                ))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text("Resolved Upstream Target")
                                .font(ty::CAPTION)
                                .color(t.text_subtle)
                                .single_line(),
                        )
                        .child(
                            text(format!("{}/{}", dec.provider_id, dec.model))
                                .font(ty::MONO_MEDIUM)
                                .color(t.text_strong)
                                .truncate(),
                        ),
                ),
        )
        .child(
            text(format!("~{} tok", format_u64_commas(dec.estimated_tokens)))
                .font(tabular(ty::CAPTION_MEDIUM))
                .color(t.text_subtle)
                .single_line(),
        );

    let mut steps_col = col().key("sim-trace-steps").w_full().gap(6.0);
    for (idx, step) in dec.steps.iter().enumerate() {
        let num = idx + 1;
        steps_col = steps_col.child(
            row()
                .key(format!("sim-trace-step-{idx}"))
                .w_full()
                .items_start()
                .gap(8.0)
                .child(
                    row()
                        .size(18.0, 18.0)
                        .center()
                        .radius(999.0)
                        .fill(t.base)
                        .border(1.0, t.hairline)
                        .child(
                            text(num.to_string())
                                .font(tabular(ty::CAPTION_SEMIBOLD))
                                .color(t.text_subtle)
                                .single_line(),
                        ),
                )
                .child(
                    text(step)
                        .font(ty::CAPTION)
                        .color(t.text_default)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );
    }

    col()
        .key("sim-trace-panel")
        .w_full()
        .gap(10.0)
        .padding(14.0)
        .radius(k.radius.md)
        .continuous_corners()
        .fill(t.recessed)
        .border(1.0, t.line)
        .child(resolved_header)
        .child(badges)
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(
                    text("Evaluation Trace")
                        .font(ty::CAPTION_SEMIBOLD)
                        .color(t.text_subtle)
                        .single_line(),
                )
                .child(steps_col),
        )
}

// ── 4. Composable Router.rules[] ───────────────────────────────────────────────

fn build_rules_card(s: &AppState, k: &Kit, t: &KumoTokens) -> El {
    let total = s.config.rules.len();
    let count_badge = format!("{total} {}", if total == 1 { "rule" } else { "rules" });

    let header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            row()
                .items_center()
                .gap(8.0)
                .child(
                    text("Composable Router.rules[]")
                        .font(ty::SECONDARY_SEMIBOLD)
                        .color(t.text_strong)
                        .single_line(),
                )
                .child(status_pill(k, t, &count_badge, StatusTone::Neutral)),
        )
        .child(
            text(
                "Evaluated in ascending priority order · supports prefix, condition & script rules",
            )
            .font(ty::CAPTION)
            .color(t.text_subtle)
            .single_line(),
        );

    // Inline Quick-Add Prefix / Condition Rule Bar
    let quick_add = row()
        .key("routing-rule-quick-add")
        .w_full()
        .items_end()
        .gap(10.0)
        .padding(12.0)
        .radius(k.radius.md)
        .continuous_corners()
        .fill(t.recessed)
        .border(1.0, t.hairline)
        .child(
            col().key("rule-add-name-col").grow(0.95).min_w(0.0).child(
                Field::new()
                    .label("Rule Name")
                    .control(
                        TextInput::new(&s.rule_name_edit)
                            .label("Rule Name")
                            .placeholder("e.g. Haiku → DeepSeek")
                            .width(None)
                            .on_edit(|st: &mut AppState| &mut st.rule_name_edit)
                            .build(k)
                            .key("rule-add-name-input"),
                    )
                    .build(k)
                    .key("rule-add-name-field"),
            ),
        )
        .child(
            col()
                .key("rule-add-prefix-col")
                .grow(1.15)
                .min_w(0.0)
                .child(
                    Field::new()
                        .label("Model Prefix or field:op:value")
                        .control(
                            TextInput::new(&s.rule_prefix_edit)
                                .label("Model Prefix or Condition")
                                .placeholder("claude-haiku or prompt:contains:sql")
                                .width(None)
                                .on_edit(|st: &mut AppState| &mut st.rule_prefix_edit)
                                .build(k)
                                .key("rule-add-prefix-input"),
                        )
                        .build(k)
                        .key("rule-add-prefix-field"),
                ),
        )
        .child(
            col()
                .key("rule-add-target-col")
                .grow(1.15)
                .min_w(0.0)
                .child(
                    Field::new()
                        .label("Route Target")
                        .control(
                            TextInput::new(&s.rule_target_edit)
                                .label("Rule Target")
                                .placeholder("deepseek,deepseek-chat")
                                .width(None)
                                .on_edit(|st: &mut AppState| &mut st.rule_target_edit)
                                .build(k)
                                .key("rule-add-target-input"),
                        )
                        .build(k)
                        .key("rule-add-target-field"),
                )
                .child(crate::components::target_effort(
                    k,
                    t,
                    "rule-effort",
                    &s.rule_target_edit.text,
                    |st| &mut st.rule_target_edit,
                )),
        )
        .child(kumo_primary_button(
            k,
            t,
            "routing-add-rule-btn",
            "+ Add Rule",
            ButtonSize::Base,
            |st: &mut AppState| {
                let raw_match = st.rule_prefix_edit.text.trim().to_string();
                let target = st.rule_target_edit.text.trim().to_string();
                if raw_match.is_empty() || target.is_empty() {
                    st.push_toast(
                        "Missing rule fields",
                        Some("Enter both a match prefix/condition and a route target.".to_string()),
                        StatusTone::Warning,
                    );
                    return;
                }

                let name = {
                    let trimmed = st.rule_name_edit.text.trim();
                    if trimmed.is_empty() {
                        format!("Route {raw_match}")
                    } else {
                        trimmed.to_string()
                    }
                };

                let next_priority = st
                    .config
                    .rules
                    .iter()
                    .map(|r| r.priority)
                    .max()
                    .map(|p| p + 10)
                    .unwrap_or(10);

                let (match_kind, conditions, model_prefix) = parse_quick_rule_match(&raw_match);
                let id = format!(
                    "rule-{}-{}",
                    slugify(&name),
                    st.config.rules.len().saturating_add(1)
                );

                let rule = RoutingRule {
                    id,
                    name: name.clone(),
                    enabled: true,
                    priority: next_priority,
                    match_kind,
                    conditions,
                    model_prefix,
                    script: None,
                    target,
                    fallback_targets: Vec::new(),
                    rewrite_ops: Vec::new(),
                };

                st.config.rules.push(rule.clone());
                st.send_cmd(BackendCommand::UpsertRule(rule));
                st.rule_name_edit.clear();
                st.rule_prefix_edit.clear();
                st.rule_target_edit.clear();
                st.run_local_simulation();
                st.push_toast("Routing rule added", Some(name), StatusTone::Success);
            },
        ));

    let rules_body = if s.config.rules.is_empty() {
        empty_state(
            k,
            t,
            "No custom routing rules configured",
            "Add a model prefix or condition rule above to intercept matching traffic before scenario routing.",
            None,
        )
    } else {
        let mut sorted: Vec<&RoutingRule> = s.config.rules.iter().collect();
        sorted.sort_by_key(|r| r.priority);

        let mut list = col().key("routing-rules-list").w_full().gap(2.0);
        for (idx, rule) in sorted.into_iter().enumerate() {
            list = list.child(build_rule_row(k, t, idx, rule));
        }
        list
    };

    layer_card(
        t,
        Some(header),
        col().w_full().gap(14.0).child(quick_add).child(rules_body),
    )
    .key("routing-rules-card")
}

fn build_rule_row(k: &Kit, t: &KumoTokens, idx: usize, rule: &RoutingRule) -> El {
    let (kind_label, kind_tone) = match rule.match_kind {
        RuleMatchKind::Condition => ("Condition", StatusTone::Brand),
        RuleMatchKind::ModelPrefix => ("ModelPrefix", StatusTone::Info),
        RuleMatchKind::Script => ("Script", StatusTone::Orange),
    };

    let summary = summarize_rule_match(rule);
    let rule_id_toggle = rule.id.clone();
    let rule_id_delete = rule.id.clone();
    let rule_name_delete = rule.name.clone();

    let mut target_chain = row()
        .items_center()
        .gap(6.0)
        .min_w(0.0)
        .shrink()
        .child(icon(&glyphs::ARROW_RIGHT, 12.0).color(t.text_placeholder))
        .child(
            row()
                .px(8.0)
                .py(3.0)
                .radius(k.radius.sm)
                .fill(t.tint)
                .border(1.0, t.hairline)
                .child(
                    text(&rule.target)
                        .font(ty::MONO_SM)
                        .color(t.text_strong)
                        .truncate(),
                ),
        );

    if !rule.fallback_targets.is_empty() {
        target_chain = target_chain.child(
            row()
                .px(6.0)
                .py(3.0)
                .radius(k.radius.sm)
                .fill(t.recessed)
                .border(1.0, t.hairline)
                .child(
                    text(format!("+{} fallback", rule.fallback_targets.len()))
                        .font(tabular(ty::CAPTION))
                        .color(t.text_subtle)
                        .single_line(),
                ),
        );
    }

    if !rule.rewrite_ops.is_empty() {
        target_chain = target_chain.child(
            row()
                .px(6.0)
                .py(3.0)
                .radius(k.radius.sm)
                .fill(t.brand_tint)
                .child(
                    text(format!("{} rewrite", rule.rewrite_ops.len()))
                        .font(tabular(ty::CAPTION_MEDIUM))
                        .color(t.brand_text)
                        .single_line(),
                ),
        );
    }

    let mut row_el = row()
        .key(format!("routing-rule-row-{}", rule.id))
        .w_full()
        .items_center()
        .justify_between()
        .gap(12.0)
        .py(10.0)
        .px(6.0);

    if idx > 0 {
        row_el = row_el.border_sides([1.0, 0.0, 0.0, 0.0], t.hairline);
    }

    row_el
        .child(
            row()
                .items_center()
                .gap(10.0)
                .grow(1.0)
                .min_w(0.0)
                .child(
                    row()
                        .h(24.0)
                        .px(7.0)
                        .center()
                        .radius(k.radius.sm)
                        .fill(t.recessed)
                        .border(1.0, t.hairline)
                        .child(
                            text(format!("P{}", rule.priority))
                                .font(tabular(ty::MONO_SM))
                                .color(t.text_subtle)
                                .single_line(),
                        ),
                )
                .child(status_pill(k, t, kind_label, kind_tone))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(&rule.name)
                                .font(ty::SECONDARY_SEMIBOLD)
                                .color(if rule.enabled {
                                    t.text_strong
                                } else {
                                    t.text_subtle
                                })
                                .truncate(),
                        )
                        .child(
                            text(summary)
                                .font(ty::MONO_SM)
                                .color(t.text_subtle)
                                .truncate(),
                        ),
                ),
        )
        .child(
            row()
                .items_center()
                .gap(10.0)
                .child(target_chain)
                .child(
                    Switch::new(rule.enabled)
                        .key(format!("routing-rule-switch-{}", rule.id))
                        .label(format!("Toggle rule {}", rule.name))
                        .hide_label()
                        .flat()
                        .track_on_color(t.brand)
                        .on_toggle(move |st: &mut AppState| {
                            if let Some(found) =
                                st.config.rules.iter_mut().find(|r| r.id == rule_id_toggle)
                            {
                                found.enabled = !found.enabled;
                                let updated = found.clone();
                                st.send_cmd(BackendCommand::UpsertRule(updated));
                                st.run_local_simulation();
                            }
                        })
                        .build(k)
                        .min_h(24.0),
                )
                .child(kumo_ghost_button(
                    k,
                    t,
                    format!("routing-rule-del-{}", rule.id),
                    "Delete",
                    ButtonSize::Sm,
                    move |st: &mut AppState| {
                        st.config.rules.retain(|r| r.id != rule_id_delete);
                        st.send_cmd(BackendCommand::DeleteRule(rule_id_delete.clone()));
                        st.run_local_simulation();
                        st.push_toast(
                            "Routing rule deleted",
                            Some(rule_name_delete.clone()),
                            StatusTone::Warning,
                        );
                    },
                )),
        )
}

// ── Rule Parsing & Formatting Helpers ──────────────────────────────────────────

fn parse_quick_rule_match(raw: &str) -> (RuleMatchKind, Vec<RuleCondition>, Option<String>) {
    let parts: Vec<&str> = raw.splitn(3, ':').collect();
    if parts.len() == 3 {
        let field = parts[0].trim();
        let op_raw = parts[1].trim().to_ascii_lowercase();
        let val_raw = parts[2].trim();
        let op = match op_raw.as_str() {
            "eq" | "==" | "equals" => Some(RuleOperator::Eq),
            "neq" | "!=" => Some(RuleOperator::Neq),
            "contains" => Some(RuleOperator::Contains),
            "not_contains" | "not-contains" => Some(RuleOperator::NotContains),
            "starts_with" | "starts-with" => Some(RuleOperator::StartsWith),
            "ends_with" | "ends-with" => Some(RuleOperator::EndsWith),
            "regex" => Some(RuleOperator::Regex),
            "gt" | ">" => Some(RuleOperator::Gt),
            "lt" | "<" => Some(RuleOperator::Lt),
            "in" => Some(RuleOperator::In),
            _ => None,
        };
        if let Some(operator) = op
            && !field.is_empty()
            && !val_raw.is_empty()
        {
            let value = if let Ok(n) = val_raw.parse::<i64>() {
                serde_json::Value::Number(n.into())
            } else if val_raw.eq_ignore_ascii_case("true") {
                serde_json::Value::Bool(true)
            } else if val_raw.eq_ignore_ascii_case("false") {
                serde_json::Value::Bool(false)
            } else {
                serde_json::Value::String(val_raw.to_string())
            };
            return (
                RuleMatchKind::Condition,
                vec![RuleCondition {
                    field: field.to_string(),
                    operator,
                    value,
                    case_insensitive: true,
                }],
                None,
            );
        }
    }

    (
        RuleMatchKind::ModelPrefix,
        Vec::new(),
        Some(raw.to_string()),
    )
}

fn summarize_rule_match(rule: &RoutingRule) -> String {
    match rule.match_kind {
        RuleMatchKind::ModelPrefix => {
            let prefix = rule.model_prefix.as_deref().unwrap_or("*");
            format!("model starts with \"{prefix}\"")
        }
        RuleMatchKind::Condition => {
            if rule.conditions.is_empty() {
                "matches all requests".to_string()
            } else {
                rule.conditions
                    .iter()
                    .map(|c| format!("{} {} {}", c.field, operator_symbol(c.operator), c.value))
                    .collect::<Vec<_>>()
                    .join(" && ")
            }
        }
        RuleMatchKind::Script => {
            let excerpt = rule
                .script
                .as_deref()
                .unwrap_or("<custom script>")
                .lines()
                .next()
                .unwrap_or("<custom script>");
            format!("script: {excerpt}")
        }
    }
}

fn operator_symbol(op: RuleOperator) -> &'static str {
    match op {
        RuleOperator::Eq => "==",
        RuleOperator::Neq => "!=",
        RuleOperator::Contains => "contains",
        RuleOperator::NotContains => "!contains",
        RuleOperator::StartsWith => "starts_with",
        RuleOperator::EndsWith => "ends_with",
        RuleOperator::Regex => "~=",
        RuleOperator::Gt => ">",
        RuleOperator::Lt => "<",
        RuleOperator::In => "in",
    }
}

fn slugify(raw: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    let trimmed = slug.trim_end_matches('-');
    if trimmed.is_empty() {
        "rule".to_string()
    } else {
        trimmed.to_string()
    }
}

fn format_u64_commas(n: u64) -> String {
    let raw = n.to_string();
    let mut out = String::with_capacity(raw.len() + raw.len() / 3);
    for (idx, ch) in raw.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{kumo_kit, kumo_tokens};
    use rune::{Cx, Env, Runtime};

    fn render_routing_root(s: &AppState, _cx: &mut Cx<AppState>) -> El {
        let dark = s.is_dark(false);
        let k = kumo_kit(dark);
        let t = kumo_tokens(dark);
        let mut layer = Vec::new();
        let root = view(s, k, &t, &mut layer);
        assert!(layer.is_empty());
        root
    }

    #[test]
    fn routing_view_renders_scenarios_simulator_and_rules_with_unique_keys() {
        for dark in [false, true] {
            let mut state = AppState::demo_seeded();
            state.theme_override = Some(dark);
            let mut rt = Runtime::new(
                state,
                render_routing_root,
                (1360.0, 960.0),
                Env::new(dark, 2.0),
            );
            rt.frame(0.0);

            assert!(
                rt.duplicate_keys().is_empty(),
                "routing had duplicate keys (dark={dark}): {:?}",
                rt.duplicate_keys()
            );
            assert!(rt.find("view-routing").is_some());
            assert!(rt.find("routing-scenarios-card").is_some());
            assert!(rt.find("routing-simulator-card").is_some());
            assert!(rt.find("sim-trace-panel").is_some());
            assert!(rt.find("routing-rules-card").is_some());
        }
    }

    #[test]
    fn routing_simulator_presets_update_live_decision() {
        let mut rt = Runtime::new(
            AppState::demo_seeded(),
            render_routing_root,
            (1360.0, 960.0),
            Env::new(false, 2.0),
        );
        rt.frame(0.0);

        rt.click("sim-preset-long");
        let long_dec = rt
            .state
            .route_sim
            .last_decision
            .as_ref()
            .expect("long preset should produce decision");
        assert!(long_dec.estimated_tokens >= 80_000);

        rt.click("sim-preset-subagent");
        let sub_dec = rt
            .state
            .route_sim
            .last_decision
            .as_ref()
            .expect("subagent preset should produce decision");
        assert_eq!(sub_dec.provider_id, "deepseek");
        assert_eq!(sub_dec.model, "deepseek-reasoner");
    }

    #[test]
    fn routing_view_renders_cleanly_when_empty() {
        let mut rt = Runtime::new(
            AppState::new(),
            render_routing_root,
            (1280.0, 900.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);

        assert!(rt.duplicate_keys().is_empty());
        assert!(rt.find("sim-trace-empty").is_some());
        assert!(rt.find("routing-add-rule-btn").is_some());
    }

    #[test]
    fn quick_rule_parser_distinguishes_prefix_and_condition_syntax() {
        let (kind_p, conds_p, prefix_p) = parse_quick_rule_match("claude-3-5-haiku");
        assert_eq!(kind_p, RuleMatchKind::ModelPrefix);
        assert!(conds_p.is_empty());
        assert_eq!(prefix_p.as_deref(), Some("claude-3-5-haiku"));

        let (kind_c, conds_c, prefix_c) = parse_quick_rule_match("estimated_tokens:gt:50000");
        assert_eq!(kind_c, RuleMatchKind::Condition);
        assert!(prefix_c.is_none());
        assert_eq!(conds_c.len(), 1);
        assert_eq!(conds_c[0].field, "estimated_tokens");
        assert_eq!(conds_c[0].operator, RuleOperator::Gt);
        assert_eq!(conds_c[0].value, serde_json::json!(50000));
    }
}
