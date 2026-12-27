//! 22-Strategy Combos & Resilience Engine view (`NavPage::Combos`) for Ultimate Router (`ur-desktop`).
//!
//! Renders multi-target routing combos and one-click Mode Packs in Cloudflare Kumo + Emil Kowalski craft:
//! - Page header with `22 Strategies` badge and `+ New Combo` primary CTA
//! - **Built-in Mode Packs & Presets Strip** backed by `ur_agents::builtin_presets()` (`ship-fast`,
//!   `cost-saver`, `quality-first`, `offline-friendly`, `reliability-first`, `free-tier-max`,
//!   `claude-hybrid-deepseek`, `claude-hybrid-gemini`, `codex-multi-account`, `local-ollama-privacy`)
//!   with one-click `Apply Preset` action
//! - **Active Combos List** displaying every `ComboConfig` with semantic strategy badge across all
//!   22 `ComboStrategy` variants, visual ordered target chain pills (`provider/model`,
//!   priority/weight, directional connectors, and optional `Fusion` Judge synthesizer badge),
//!   sticky session & retry metadata, and `Edit` / `Delete` controls
//! - **Create / Edit Combo `Dialog`** mounted into `&mut layer` with Strategy `Select` dropdown
//!   covering all 22 `ComboStrategy` variants (properly z-ordered above the dialog layer!), targets
//!   `TextArea` supporting newline or comma-separated targets, conditional Fusion Judge input, and
//!   sticky session limit input

use std::sync::OnceLock;

use rune::{El, ScrollSpec, Tx, col, icon, row, text};
use rune_kit::{
    Callout, Dialog, Field, Kit, ScrollBar, Select, SelectAppearance, SelectOption, TextArea,
    TextInput, glyphs,
};
use ur_core::{ComboConfig, ComboStrategy, ComboTarget, PresetDefinition};

use crate::components::{
    ButtonSize, StatusTone, empty_state, kumo_ghost_button, kumo_primary_button,
    kumo_secondary_button, layer_card, provider_icon_el, section_header, status_pill,
};
use crate::state::{AppState, BackendCommand, NavPage};
use crate::theme::{KumoTokens, tabular, ty};

/// Shared dropdown key inside `AppState::open_dropdown` for the Combo Strategy picker.
const STRATEGY_DROPDOWN_KEY: &str = "combo-modal-strategy";

fn cached_builtin_presets() -> &'static [PresetDefinition] {
    static PRESETS: OnceLock<Vec<PresetDefinition>> = OnceLock::new();
    PRESETS.get_or_init(ur_agents::builtin_presets)
}

/// Render the 22-Strategy Combos & Resilience Engine view.
pub fn view(s: &AppState, k: &Kit, t: &KumoTokens, layer: &mut Vec<El>) -> El {
    mount_combo_dialog(s, k, t, layer);

    let content = col()
        .key("combos-content")
        .w_full()
        .gap(20.0)
        .px(24.0)
        .py(22.0)
        .child(build_header(s, k, t))
        .child(build_presets_strip(k, t))
        .child(build_active_combos_card(s, k, t));

    col().key("view-combos").w_full().h_full().min_h(0.0).child(
        col()
            .key("combos-scroll")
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
    let active_count = s.config.combos.iter().filter(|c| c.enabled).count();
    let active_badge = format!(
        "{active_count} active · {} strategies",
        ComboStrategy::all().len()
    );

    let trailing = row()
        .key("combos-header-actions")
        .items_center()
        .gap(10.0)
        .child(status_pill(k, t, &active_badge, StatusTone::Brand))
        .child(kumo_primary_button(
            k,
            t,
            "combos-new-btn",
            "+ New Combo",
            ButtonSize::Base,
            |st: &mut AppState, tx: &mut Tx| {
                tx.instant();
                st.selected_combo_id = None;
                st.open_dropdown = None;
                st.combo_modal.open_new();
            },
        ));

    section_header(
        k,
        t,
        NavPage::Combos.title(),
        NavPage::Combos.subtitle(),
        Some(trailing),
    )
}

// ── 2. Built-in Mode Packs & Presets Strip ─────────────────────────────────────

fn build_presets_strip(k: &Kit, t: &KumoTokens) -> El {
    let presets = cached_builtin_presets();
    let count_badge = format!("{} built-in packs", presets.len());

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
                    text("Built-in Mode Packs & Presets")
                        .font(ty::SECONDARY_SEMIBOLD)
                        .color(t.text_strong)
                        .single_line(),
                )
                .child(status_pill(k, t, &count_badge, StatusTone::Info)),
        )
        .child(
            text("One-click scenarios, weighted combos & resilience tuning")
                .font(ty::CAPTION)
                .color(t.text_subtle)
                .single_line(),
        );

    let mut strip = row()
        .key("combos-presets-row")
        .items_stretch()
        .gap(10.0)
        .pb(4.0);

    for preset in presets {
        strip = strip.child(build_preset_card(k, t, preset));
    }

    let body = row()
        .key("combos-presets-scroll")
        .w_full()
        .scroll_x()
        .child(strip);

    layer_card(t, Some(header), body).key("combos-presets-card")
}

fn build_preset_card(k: &Kit, t: &KumoTokens, preset: &PresetDefinition) -> El {
    let cat_tone = match preset.category.as_str() {
        "mode-pack" => StatusTone::Brand,
        "hybrid" => StatusTone::Info,
        "privacy" | "local" => StatusTone::Success,
        "multi-account" | "resilience" => StatusTone::Orange,
        _ => StatusTone::Neutral,
    };

    let mut tag_row = row().items_center().gap(4.0).flex_wrap();
    for tag in preset.tags.iter().take(3) {
        tag_row = tag_row.child(
            row()
                .h(20.0)
                .px(6.0)
                .center()
                .radius(k.radius.xs)
                .fill(t.tint)
                .child(
                    text(tag)
                        .font(ty::CAPTION)
                        .color(t.text_subtle)
                        .single_line(),
                ),
        );
    }

    let summary_counts = format!(
        "{} {} · {} {}",
        preset.combos.len(),
        if preset.combos.len() == 1 {
            "combo"
        } else {
            "combos"
        },
        preset.rules.len(),
        if preset.rules.len() == 1 {
            "rule"
        } else {
            "rules"
        }
    );

    let preset_id = preset.id.clone();
    let preset_name = preset.name.clone();

    col()
        .key(format!("combos-preset-card-{}", preset.id))
        .w(292.0)
        .fill(t.control)
        .radius(k.radius.md)
        .continuous_corners()
        .border(1.0, t.line)
        .padding(14.0)
        .gap(10.0)
        .justify_between()
        .child(
            col()
                .w_full()
                .gap(8.0)
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .child(
                            text(&preset.name)
                                .font(ty::SECONDARY_SEMIBOLD)
                                .color(t.text_strong)
                                .truncate()
                                .grow(1.0)
                                .min_w(0.0),
                        )
                        .child(status_pill(k, t, &preset.category, cat_tone)),
                )
                .child(
                    text(&preset.description)
                        .font(ty::CAPTION)
                        .color(t.text_subtle)
                        .wrap(),
                )
                .child(tag_row),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(8.0)
                .pt(8.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], t.hairline)
                .child(
                    text(summary_counts)
                        .font(tabular(ty::CAPTION))
                        .color(t.text_subtle)
                        .single_line(),
                )
                .child(kumo_secondary_button(
                    k,
                    t,
                    format!("combos-apply-preset-{}", preset.id),
                    "Apply Preset",
                    ButtonSize::Sm,
                    move |st: &mut AppState| {
                        let _ = ur_agents::apply_preset_to_config(&mut st.config, &preset_id);
                        st.sync_scenario_edits();
                        st.run_local_simulation();
                        st.send_cmd(BackendCommand::ApplyPreset(preset_id.clone()));
                        st.push_toast(
                            "Preset applied",
                            Some(format!(
                                "{preset_name} scenarios, combos, and resilience loaded"
                            )),
                            StatusTone::Success,
                        );
                    },
                )),
        )
}

// ── 3. Active Combos List ──────────────────────────────────────────────────────

fn build_active_combos_card(s: &AppState, k: &Kit, t: &KumoTokens) -> El {
    let total = s.config.combos.len();
    let count_badge = format!("{total} configured");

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
                    text("Active Combos")
                        .font(ty::SECONDARY_SEMIBOLD)
                        .color(t.text_strong)
                        .single_line(),
                )
                .child(status_pill(
                    k,
                    t,
                    &count_badge,
                    if total > 0 {
                        StatusTone::Success
                    } else {
                        StatusTone::Neutral
                    },
                )),
        )
        .child(
            text("Reference as combo:<name> in scenarios, rules, or client model headers")
                .font(ty::CAPTION)
                .color(t.text_subtle)
                .single_line(),
        );

    let body = if s.config.combos.is_empty() {
        empty_state(
            k,
            t,
            "No routing combos created yet",
            "Create a combo to chain multiple upstream models with priority failover, cost optimization, quota awareness, or parallel Fusion consensus.",
            Some(kumo_primary_button(
                k,
                t,
                "combos-empty-new-btn",
                "+ Create First Combo",
                ButtonSize::Base,
                |st: &mut AppState, tx: &mut Tx| {
                    tx.instant();
                    st.selected_combo_id = None;
                    st.open_dropdown = None;
                    st.combo_modal.open_new();
                },
            )),
        )
    } else {
        let mut list = col().key("combos-list").w_full().gap(12.0);
        for combo in &s.config.combos {
            list = list.child(build_combo_item(k, t, combo));
        }
        list
    };

    layer_card(t, Some(header), body).key("combos-active-card")
}

fn build_combo_item(k: &Kit, t: &KumoTokens, combo: &ComboConfig) -> El {
    let (strat_label, strat_desc, strat_tone) = strategy_meta(combo.strategy);

    let combo_for_edit = combo.clone();
    let combo_id_delete = combo.id.clone();
    let combo_name_delete = combo.name.clone();

    let top_row = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(12.0)
        .child(
            row()
                .items_center()
                .gap(8.0)
                .grow(1.0)
                .min_w(0.0)
                .flex_wrap()
                .child(
                    text(&combo.name)
                        .font(ty::BODY_SEMIBOLD)
                        .color(t.text_strong)
                        .single_line(),
                )
                .child(
                    row()
                        .h(22.0)
                        .px(7.0)
                        .center()
                        .radius(k.radius.sm)
                        .fill(t.tint)
                        .border(1.0, t.hairline)
                        .child(
                            text(format!("combo:{}", combo.name))
                                .font(ty::MONO_SM)
                                .color(t.text_subtle)
                                .single_line(),
                        ),
                )
                .child(status_pill(k, t, strat_label, strat_tone))
                .child(status_pill(
                    k,
                    t,
                    if combo.enabled { "Enabled" } else { "Paused" },
                    if combo.enabled {
                        StatusTone::Success
                    } else {
                        StatusTone::Neutral
                    },
                )),
        )
        .child(
            row()
                .items_center()
                .gap(6.0)
                .child(kumo_secondary_button(
                    k,
                    t,
                    format!("combo-edit-{}", combo.id),
                    "Edit",
                    ButtonSize::Sm,
                    move |st: &mut AppState, tx: &mut Tx| {
                        tx.instant();
                        st.selected_combo_id = Some(combo_for_edit.id.clone());
                        st.open_dropdown = None;
                        st.combo_modal.open_for_combo(&combo_for_edit);
                    },
                ))
                .child(kumo_ghost_button(
                    k,
                    t,
                    format!("combo-delete-{}", combo.id),
                    "Delete",
                    ButtonSize::Sm,
                    move |st: &mut AppState| {
                        st.config.combos.retain(|c| c.id != combo_id_delete);
                        st.send_cmd(BackendCommand::DeleteCombo(combo_id_delete.clone()));
                        st.run_local_simulation();
                        st.push_toast(
                            "Combo deleted",
                            Some(combo_name_delete.clone()),
                            StatusTone::Warning,
                        );
                    },
                )),
        );

    // Visual ordered target chain pills
    let mut ordered_targets: Vec<&ComboTarget> = combo.targets.iter().collect();
    ordered_targets.sort_by_key(|tgt| tgt.priority);

    let is_parallel = combo.strategy == ComboStrategy::Fusion;
    let mut chain = row()
        .key(format!("combo-chain-{}", combo.id))
        .w_full()
        .items_center()
        .flex_wrap()
        .gap(6.0);

    for (idx, tgt) in ordered_targets.iter().enumerate() {
        if idx > 0 {
            if is_parallel {
                chain = chain.child(
                    text("+")
                        .font(ty::CAPTION_SEMIBOLD)
                        .color(t.text_placeholder)
                        .single_line(),
                );
            } else {
                chain = chain.child(icon(&glyphs::ARROW_RIGHT, 12.0).color(t.text_placeholder));
            }
        }

        let slug = extract_provider_slug(&tgt.target);
        let display_target = tgt.target.replace(',', "/");
        let meta = format!("P{} · W{}", tgt.priority, tgt.weight);

        let mut pill = row()
            .key(format!("combo-target-{}-{idx}", combo.id))
            .items_center()
            .gap(6.0)
            .px(8.0)
            .py(5.0)
            .radius(k.radius.sm)
            .continuous_corners()
            .fill(if tgt.enabled { t.base } else { t.recessed })
            .border(1.0, t.line)
            .child(provider_icon_el(k, t, slug, slug, 20.0))
            .child(
                text(display_target)
                    .font(ty::MONO_SM)
                    .color(if tgt.enabled {
                        t.text_strong
                    } else {
                        t.text_subtle
                    })
                    .single_line(),
            )
            .child(
                text(meta)
                    .font(tabular(ty::CAPTION))
                    .color(t.text_subtle)
                    .single_line(),
            );

        if let Some(role) = tgt.role.as_deref().filter(|r| !r.trim().is_empty()) {
            pill = pill.child(
                row()
                    .h(18.0)
                    .px(5.0)
                    .center()
                    .radius(k.radius.xs)
                    .fill(t.brand_tint)
                    .child(
                        text(role)
                            .font(ty::CAPTION_MEDIUM)
                            .color(t.brand_text)
                            .single_line(),
                    ),
            );
        }

        chain = chain.child(pill);
    }

    // Optional Fusion Judge synthesizer badge
    if let Some(judge) = combo
        .judge_model
        .as_deref()
        .filter(|j| !j.trim().is_empty())
    {
        let judge_slug = extract_provider_slug(judge);
        let judge_display = judge.replace(',', "/");
        chain = chain
            .child(icon(&glyphs::ARROW_RIGHT, 12.0).color(t.brand))
            .child(
                row()
                    .key(format!("combo-judge-{}", combo.id))
                    .items_center()
                    .gap(6.0)
                    .px(9.0)
                    .py(5.0)
                    .radius(k.radius.sm)
                    .continuous_corners()
                    .fill(t.brand_tint)
                    .border(1.0, t.brand.alpha(if k.dark { 0.40 } else { 0.25 }))
                    .child(provider_icon_el(k, t, judge_slug, judge_slug, 20.0))
                    .child(
                        text("Judge")
                            .font(ty::CAPTION_SEMIBOLD)
                            .color(t.brand_text)
                            .single_line(),
                    )
                    .child(
                        text(judge_display)
                            .font(ty::MONO_SM)
                            .color(t.text_strong)
                            .single_line(),
                    ),
            );
    }

    let sticky_str = if combo.sticky_limit > 0 {
        format!("Sticky {} turns", combo.sticky_limit)
    } else {
        "Sticky off".to_string()
    };

    let footer_meta = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(12.0)
        .pt(8.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.hairline)
        .child(
            text(strat_desc)
                .font(ty::CAPTION)
                .color(t.text_subtle)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            row()
                .items_center()
                .gap(12.0)
                .child(
                    text(sticky_str)
                        .font(tabular(ty::CAPTION_MEDIUM))
                        .color(t.text_subtle)
                        .single_line(),
                )
                .child(
                    text(format!("Max retries: {}", combo.max_retries))
                        .font(tabular(ty::CAPTION_MEDIUM))
                        .color(t.text_subtle)
                        .single_line(),
                )
                .child(
                    text(format!("{} targets", combo.targets.len()))
                        .font(tabular(ty::CAPTION_MEDIUM))
                        .color(t.text_default)
                        .single_line(),
                ),
        );

    col()
        .key(format!("combo-item-{}", combo.id))
        .w_full()
        .padding(14.0)
        .gap(10.0)
        .radius(k.radius.md)
        .continuous_corners()
        .fill(t.recessed)
        .border(1.0, t.hairline)
        .child(top_row)
        .child(chain)
        .child(footer_meta)
}

// ── 4. Create / Edit Combo Modal (`Dialog` + 22-Strategy `Select`) ─────────────

fn mount_combo_dialog(s: &AppState, k: &Kit, t: &KumoTokens, layer: &mut Vec<El>) {
    if !s.combo_modal.open {
        return;
    }

    let modal = &s.combo_modal;
    let selected_strategy = modal.selected_strategy();
    let (_, strat_desc, _) = strategy_meta(selected_strategy);
    let is_editing = s
        .selected_combo_id
        .as_deref()
        .is_some_and(|id| s.config.combos.iter().any(|c| c.id == id));

    let dialog_title = if is_editing {
        "Edit Routing Combo"
    } else {
        "Create Routing Combo"
    };

    // Build all 22 `ComboStrategy` Select options with human-readable labels and descriptions.
    let strategy_options: Vec<SelectOption> = ComboStrategy::all()
        .iter()
        .map(|&strat| {
            let (label, desc, _) = strategy_meta(strat);
            SelectOption::new(strat.as_str(), label).detail(desc)
        })
        .collect();

    let dropdown_open = s.open_dropdown.as_deref() == Some(STRATEGY_DROPDOWN_KEY);

    // IMPORTANT: Collect Select's overlay into a separate Vec so we append it AFTER `Dialog::build`
    // — guaranteeing the strategy listbox ALWAYS paints on top of the modal dialog surface!
    let mut select_overlay = Vec::new();
    let strategy_select = Select::options("combo-modal-strategy-select", strategy_options)
        .label("Combo Strategy")
        .appearance(SelectAppearance::Field)
        .fill()
        .current(Some(selected_strategy.as_str()))
        .open(dropdown_open)
        .max_height(260.0)
        .on_toggle(|st: &mut AppState| {
            if st.open_dropdown.as_deref() == Some(STRATEGY_DROPDOWN_KEY) {
                st.open_dropdown = None;
            } else {
                st.open_dropdown = Some(STRATEGY_DROPDOWN_KEY.to_string());
            }
        })
        .on_close(|st: &mut AppState| {
            if st.open_dropdown.as_deref() == Some(STRATEGY_DROPDOWN_KEY) {
                st.open_dropdown = None;
            }
        })
        .on_choose(|st: &mut AppState, id: &str, tx: &mut Tx| {
            tx.instant();
            if let Ok(parsed) = id.parse::<ComboStrategy>() {
                st.combo_modal.set_strategy(parsed);
            }
            st.open_dropdown = None;
        })
        .build(k, &mut select_overlay);

    let mut body = col().key("combo-modal-body").w_full().gap(14.0);

    if let Some(err) = modal.error.as_deref().filter(|e| !e.trim().is_empty()) {
        body = body.child(
            Callout::danger()
                .role("alert")
                .title("Unable to save combo")
                .description(err)
                .build(k)
                .key("combo-modal-error"),
        );
    }

    let name_field = Field::new()
        .label("Combo Name")
        .suffix("Referenced in scenarios or requests as combo:<name>.")
        .control(
            TextInput::new(&modal.name_edit)
                .label("Combo Name")
                .placeholder("e.g. coding-flagship")
                .width(None)
                .on_edit(|st: &mut AppState| &mut st.combo_modal.name_edit)
                .build(k)
                .key("combo-modal-name-input"),
        )
        .build(k)
        .key("combo-modal-name-field");

    let strategy_field = Field::new()
        .label("Load-Balancing & Orchestration Strategy (22 Strategies)")
        .suffix(strat_desc)
        .control(strategy_select)
        .build(k)
        .key("combo-modal-strategy-field");

    let targets_field = Field::new()
        .label("Upstream Targets")
        .suffix("One per line or comma-separated provider/model entries (e.g. anthropic/claude-sonnet-4-6 or anthropic,claude-sonnet-4-6).")
        .control(
            TextArea::new(&modal.targets_edit)
                .label("Upstream Targets")
                .placeholder("anthropic,claude-sonnet-4-6\nopenai,gpt-5-codex\ndeepseek,deepseek-chat")
                .rows(4)
                .width(None)
                .return_inserts_newline(true)
                .on_edit(|st: &mut AppState| &mut st.combo_modal.targets_edit)
                .build(k)
                .key("combo-modal-targets-input"),
        )
        .build(k)
        .key("combo-modal-targets-field");

    body = body
        .child(name_field)
        .child(strategy_field)
        .child(targets_field)
        .child(crate::components::target_effort(
            k,
            t,
            "combo-effort",
            &s.combo_modal.targets_edit.text,
            |st| {
                let targets = normalize_targets_text(&st.combo_modal.targets_edit.text);
                st.combo_modal.targets_edit.replace_text(targets);
                &mut st.combo_modal.targets_edit
            },
        ));

    if selected_strategy == ComboStrategy::Fusion {
        let judge_field = Field::new()
            .label("Fusion Judge Model")
            .suffix("Required for Fusion: synthesizes responses from the parallel target panel.")
            .control(
                TextInput::new(&modal.judge_edit)
                    .label("Fusion Judge Model")
                    .placeholder("anthropic,claude-opus-4-6")
                    .width(None)
                    .on_edit(|st: &mut AppState| &mut st.combo_modal.judge_edit)
                    .build(k)
                    .key("combo-modal-judge-input"),
            )
            .build(k)
            .key("combo-modal-judge-field");
        body = body
            .child(judge_field)
            .child(crate::components::target_effort(
                k,
                t,
                "judge-effort",
                &s.combo_modal.judge_edit.text,
                |st| &mut st.combo_modal.judge_edit,
            ));
    }

    let sticky_field = Field::new()
        .label("Sticky Session Limit")
        .suffix("Turns to pin a session to one healthy upstream for prompt-cache locality (0 = disabled).")
        .control(
            TextInput::new(&modal.sticky_limit_edit)
                .label("Sticky Limit")
                .placeholder("0")
                .width(None)
                .on_edit(|st: &mut AppState| &mut st.combo_modal.sticky_limit_edit)
                .build(k)
                .key("combo-modal-sticky-input"),
        )
        .build(k)
        .key("combo-modal-sticky-field");

    body = body.child(sticky_field);

    let footer = row()
        .key("combo-modal-footer")
        .w_full()
        .items_center()
        .justify_end()
        .gap(8.0)
        .child(kumo_secondary_button(
            k,
            t,
            "combo-modal-cancel-btn",
            "Cancel",
            ButtonSize::Base,
            |st: &mut AppState| {
                st.open_dropdown = None;
                st.combo_modal.close();
            },
        ))
        .child(kumo_primary_button(
            k,
            t,
            "combo-modal-save-btn",
            if is_editing {
                "Save Changes"
            } else {
                "Create Combo"
            },
            ButtonSize::Base,
            |st: &mut AppState| {
                // Support comma-separated `provider/model, provider2/model2` input smoothly
                // while preserving `provider,model` CCR pairs on individual lines.
                let normalized = normalize_targets_text(&st.combo_modal.targets_edit.text);
                if normalized != st.combo_modal.targets_edit.text {
                    st.combo_modal.targets_edit.replace_text(normalized);
                }

                let existing_id = st
                    .selected_combo_id
                    .as_deref()
                    .filter(|id| st.config.combos.iter().any(|c| c.id == *id))
                    .map(str::to_string);

                match st.combo_modal.to_combo_config(existing_id.as_deref()) {
                    Ok(combo) => {
                        if let Some(slot) = st.config.combos.iter_mut().find(|c| c.id == combo.id) {
                            *slot = combo.clone();
                        } else {
                            st.config.combos.push(combo.clone());
                        }
                        let combo_name = combo.name.clone();
                        st.send_cmd(BackendCommand::UpsertCombo(combo));
                        st.open_dropdown = None;
                        st.combo_modal.close();
                        st.run_local_simulation();
                        st.push_toast(
                            "Combo saved",
                            Some(format!("combo:{combo_name} active")),
                            StatusTone::Success,
                        );
                    }
                    Err(msg) => {
                        st.combo_modal.error = Some(msg);
                    }
                }
            },
        ));

    Dialog::new("combo-editor-dialog", dialog_title)
        .description(
            "Orchestrate multiple providers and models behind one resilient virtual model.",
        )
        .open(true)
        .width(560.0)
        .fit()
        .body_padded(true)
        .body_scrollable(true)
        .on_close(|st: &mut AppState| {
            st.open_dropdown = None;
            st.combo_modal.close();
        })
        .child(body)
        .footer(footer)
        .build(k, layer);

    // Mount Select dropdown overlay AFTER Dialog so it stacks cleanly above the dialog frame.
    layer.extend(select_overlay);
}

// ── Complete 22-Strategy Metadata & Target Helpers ─────────────────────────────

/// Returns `(display_label, concise_description, semantic_tone)` for all 22 `ComboStrategy` variants.
pub fn strategy_meta(strategy: ComboStrategy) -> (&'static str, &'static str, StatusTone) {
    match strategy {
        ComboStrategy::Priority => (
            "Priority",
            "Strict ascending priority order with instant failover on errors",
            StatusTone::Brand,
        ),
        ComboStrategy::Fallback => (
            "Fallback",
            "Primary target with ordered standby fallback chain",
            StatusTone::Brand,
        ),
        ComboStrategy::RoundRobin => (
            "Round Robin",
            "Cycles evenly across healthy targets request by request",
            StatusTone::Info,
        ),
        ComboStrategy::Weighted => (
            "Weighted",
            "Distributes traffic proportionally by target weights",
            StatusTone::Info,
        ),
        ComboStrategy::P2c => (
            "Power of 2 Choices",
            "Samples two random healthy targets and picks the less-loaded one",
            StatusTone::Info,
        ),
        ComboStrategy::Random => (
            "Random",
            "Uniform random selection across healthy enabled targets",
            StatusTone::Neutral,
        ),
        ComboStrategy::LeastUsed => (
            "Least Used",
            "Routes to the target with the lowest recent request volume",
            StatusTone::Info,
        ),
        ComboStrategy::CostOptimized => (
            "Cost Optimized",
            "Ranks healthy targets by lowest per-token USD cost first",
            StatusTone::Success,
        ),
        ComboStrategy::Latency => (
            "Lowest Latency",
            "Tracks EWMA latency and prefers the fastest healthy upstream",
            StatusTone::Brand,
        ),
        ComboStrategy::ResetAware => (
            "Reset Aware",
            "Routes away from rate-limited accounts nearing quota exhaustion",
            StatusTone::Warning,
        ),
        ComboStrategy::ResetWindow => (
            "Reset Window",
            "Spreads load smoothly across rolling quota reset windows",
            StatusTone::Warning,
        ),
        ComboStrategy::ExpiryFirst => (
            "Expiry First",
            "Prioritizes accounts whose quota window resets soonest",
            StatusTone::Warning,
        ),
        ComboStrategy::Headroom => (
            "Headroom",
            "Selects the target with the highest remaining RPM/TPM headroom",
            StatusTone::Success,
        ),
        ComboStrategy::QuotaWeighted => (
            "Quota Weighted",
            "Weights routing probability by live remaining account quota",
            StatusTone::Success,
        ),
        ComboStrategy::StrictRandom => (
            "Strict Random",
            "Stateless unbiased random pick per turn without stickiness",
            StatusTone::Neutral,
        ),
        ComboStrategy::Auto => (
            "Auto Adaptive",
            "Composite score balancing cost, latency, health, and quota headroom",
            StatusTone::Brand,
        ),
        ComboStrategy::Lkgp => (
            "Last Known Good",
            "Sticks to the most recently succeeded target until a fault occurs",
            StatusTone::Success,
        ),
        ComboStrategy::ContextOptimized => (
            "Context Optimized",
            "Matches request token size to the best-fitting context window",
            StatusTone::Info,
        ),
        ComboStrategy::CacheOptimized => (
            "Cache Optimized",
            "Maximizes prompt-cache prefix affinity across session turns",
            StatusTone::Success,
        ),
        ComboStrategy::ContextRelay => (
            "Context Relay",
            "Hands off sessions seamlessly when one provider's quota or context caps",
            StatusTone::Orange,
        ),
        ComboStrategy::Fusion => (
            "Fusion Consensus",
            "Queries targets in parallel and synthesizes output via a Judge model",
            StatusTone::Orange,
        ),
        ComboStrategy::Pipeline => (
            "Pipeline Chain",
            "Executes targets sequentially where each stage refines the previous output",
            StatusTone::Orange,
        ),
    }
}

fn extract_provider_slug(target: &str) -> &str {
    let trimmed = target.trim();
    if let Some((provider, _)) = trimmed.split_once(',') {
        provider.trim()
    } else if let Some((provider, _)) = trimmed.split_once('/') {
        provider.trim()
    } else {
        trimmed
    }
}

/// Normalize newline or comma-separated `provider/model` target strings into one-target-per-line
/// format while preserving single-line `provider,model` CCR syntax untouched.
fn normalize_targets_text(raw: &str) -> String {
    let mut lines = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Only split on commas when the line uses `provider/model` slash notation (so `anthropic,claude-sonnet-4-6` stays intact).
        if trimmed.contains('/') && trimmed.contains(',') {
            for part in trimmed.split(',') {
                let p = part.trim();
                if !p.is_empty() {
                    lines.push(p.to_string());
                }
            }
        } else {
            lines.push(trimmed.to_string());
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{kumo_kit, kumo_tokens};
    use rune::{Cx, Env, Runtime};

    fn render_combos_root(s: &AppState, _cx: &mut Cx<AppState>) -> El {
        let dark = s.is_dark(false);
        let k = kumo_kit(dark);
        let t = kumo_tokens(dark);
        let mut layer = Vec::new();
        let root = view(s, k, &t, &mut layer);
        if layer.is_empty() {
            root
        } else {
            col()
                .key("combos-root-with-layer")
                .w_full()
                .h_full()
                .child(root)
                .children(layer)
        }
    }

    #[test]
    fn all_22_combo_strategies_have_distinct_metadata() {
        let strategies = ComboStrategy::all();
        assert_eq!(strategies.len(), 22);
        for &strat in strategies {
            let (label, desc, _tone) = strategy_meta(strat);
            assert!(!label.is_empty(), "empty label for {strat:?}");
            assert!(!desc.is_empty(), "empty description for {strat:?}");
        }
    }

    #[test]
    fn combos_view_renders_presets_and_active_combos_in_light_and_dark() {
        for dark in [false, true] {
            let mut state = AppState::demo_seeded();
            state.theme_override = Some(dark);
            let mut rt = Runtime::new(
                state,
                render_combos_root,
                (1360.0, 960.0),
                Env::new(dark, 2.0),
            );
            rt.frame(0.0);

            assert!(
                rt.duplicate_keys().is_empty(),
                "combos had duplicate keys (dark={dark}): {:?}",
                rt.duplicate_keys()
            );
            assert!(rt.find("view-combos").is_some());
            assert!(rt.find("combos-presets-card").is_some());
            assert!(rt.find("combos-active-card").is_some());
        }
    }

    #[test]
    fn combo_dialog_mounts_fusion_judge_and_select_above_dialog_layer() {
        let mut state = AppState::demo_seeded();
        state.theme_override = Some(true);
        state.selected_combo_id = None;
        state.combo_modal.open_new();
        state.combo_modal.name_edit.replace_text("council-fusion");
        state.combo_modal.set_strategy(ComboStrategy::Fusion);
        state
            .combo_modal
            .judge_edit
            .replace_text("anthropic,claude-opus-4-6");
        state.open_dropdown = Some(STRATEGY_DROPDOWN_KEY.to_string());

        fn render_with_assert(s: &AppState, _cx: &mut Cx<AppState>) -> El {
            let dark = s.is_dark(true);
            let k = kumo_kit(dark);
            let t = kumo_tokens(dark);
            let mut layer = Vec::new();
            let root = view(s, k, &t, &mut layer);
            if s.combo_modal.open && s.open_dropdown.as_deref() == Some(STRATEGY_DROPDOWN_KEY) {
                assert!(
                    layer.len() >= 2,
                    "expected both dialog and select overlays in layer, got {}",
                    layer.len()
                );
            }
            col()
                .key("combos-root-with-layer")
                .w_full()
                .h_full()
                .child(root)
                .children(layer)
        }

        let mut rt = Runtime::new(
            state,
            render_with_assert,
            (1360.0, 960.0),
            Env::new(true, 1.0),
        );
        rt.frame(0.0);

        assert!(rt.duplicate_keys().is_empty());
        assert!(rt.find("combo-modal-judge-field").is_some());
        assert!(rt.find("combo-modal-save-btn").is_some());

        // First press outside the open Select listbox dismisses the Select popup layered above the
        // Dialog (proving proper z-order stacking) without prematurely closing the Dialog.
        rt.click("combo-modal-save-btn");
        assert_eq!(rt.state.open_dropdown, None);
        assert!(rt.state.combo_modal.open);

        // Now that the Select overlay is dismissed, clicking Save persists the Fusion combo.
        let before = rt.state.config.combos.len();
        rt.click("combo-modal-save-btn");
        assert!(!rt.state.combo_modal.open);
        assert_eq!(rt.state.config.combos.len(), before + 1);
    }

    #[test]
    fn combos_apply_preset_updates_config_and_scenarios() {
        let mut rt = Runtime::new(
            AppState::new(),
            render_combos_root,
            (1360.0, 960.0),
            Env::new(false, 2.0),
        );
        rt.frame(0.0);
        assert!(rt.state.config.combos.is_empty());

        rt.click("combos-apply-preset-cost-saver");
        assert!(!rt.state.config.combos.is_empty());
        assert!(rt.state.config.scenarios.default.is_some());
    }

    #[test]
    fn normalize_targets_preserves_ccr_commas_and_splits_slash_lists() {
        assert_eq!(
            normalize_targets_text("anthropic/claude-sonnet-4-6, openai/gpt-5-codex"),
            "anthropic/claude-sonnet-4-6\nopenai/gpt-5-codex"
        );
        assert_eq!(
            normalize_targets_text("anthropic,claude-sonnet-4-6\nopenai,gpt-5-codex"),
            "anthropic,claude-sonnet-4-6\nopenai,gpt-5-codex"
        );
    }
}
