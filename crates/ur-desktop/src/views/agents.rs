//! Coding Agents & CLI Tools Hub (`views/agents.rs`).
//!
//! Full 42-agent integration directory with live detection badges, instant selection,
//! one-click atomic `.ur.bak`-preserving auto-patching, dry-run previewing, copyable
//! shell environment exports, and syntax-highlighted configuration previews.

use rune::{Cursor, El, ScrollSpec, Shadow, Tx, col, row, text};
use rune_kit::{
    Badge, BadgeVariant, Callout, CodeView, ControlSize, DescriptionList, Kit, TextInput,
};
use ur_agents::{AgentCategory, ConfigFormat};

use crate::components::{
    ButtonSize, StatusTone, empty_state, kumo_primary_button, kumo_secondary_button,
    section_header, status_pill,
};
use crate::state::{AgentRowView, AppState, BackendCommand};
use crate::theme::{KumoTokens, motion, tabular, ty};

/// Render the 42 Coding Agents & CLI Tools Hub studio view.
pub fn view(s: &AppState, k: &Kit, t: &KumoTokens, _layer: &mut Vec<El>) -> El {
    let total_count = s.agents.len();
    let installed_count = s.agents.iter().filter(|a| a.installed).count();
    let configured_count = s.agents.iter().filter(|a| a.configured_for_ur).count();
    let filtered = s.filtered_agents();

    let selected: Option<&AgentRowView> = s
        .selected_agent_id
        .as_deref()
        .and_then(|id| s.agents.iter().find(|a| a.spec.id == id))
        .or_else(|| filtered.first().copied())
        .or_else(|| s.agents.first());

    let mut root = col()
        .key("agents-view")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .gap(14.0);

    // ── Header with Total / Installed / Routed pills ─────────────────────────
    root = root.child(section_header(
        k,
        t,
        "Coding Agents & CLI Tools",
        "42 supported coding agents, IDE extensions, desktop IDEs, and ACP harnesses with atomic .ur.bak patching.",
        Some(
            row()
                .items_center()
                .gap(8.0)
                .child(status_pill(
                    k,
                    t,
                    &format!("{total_count} Agents"),
                    StatusTone::Neutral,
                ))
                .child(status_pill(
                    k,
                    t,
                    &format!("{installed_count} Installed"),
                    StatusTone::Info,
                ))
                .child(status_pill(
                    k,
                    t,
                    &format!("{configured_count} Routed"),
                    StatusTone::Success,
                )),
        ),
    ));

    // ── Search & Rescan Toolbar ──────────────────────────────────────────────
    let toolbar = row()
        .key("agents-toolbar")
        .w_full()
        .items_center()
        .gap(10.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(
                    TextInput::new(&s.agent_filter)
                        .label("Search coding agents")
                        .placeholder(
                            "Filter 42 agents by name, ID, category, or description (claude-code, codex, cursor, zed)...",
                        )
                        .leading_icon(k.glyph.search)
                        .clear_button()
                        .width(None)
                        .on_edit(|st: &mut AppState| &mut st.agent_filter)
                        .build(k)
                        .key("agents-search-input"),
                ),
        )
        .child(kumo_secondary_button(
            k,
            t,
            "agents-rescan-btn",
            "Rescan Local",
            ButtonSize::Sm,
            |st: &mut AppState| {
                st.send_cmd(BackendCommand::RefreshAll);
                st.push_toast(
                    "Scanning local coding agents",
                    Some("Checking PATH binaries, app bundles, and config files.".to_string()),
                    StatusTone::Info,
                );
            },
        ));
    root = root.child(toolbar);

    // ── Optional Agent Patch / Dry-Run Status Callout ────────────────────────
    if let Some(msg) = &s.last_agent_patch_msg {
        let lower = msg.to_ascii_lowercase();
        let callout = if lower.contains("error") || lower.contains("failed") {
            Callout::danger()
        } else if lower.contains("dry") || lower.contains("preview") {
            Callout::info()
        } else {
            Callout::success()
        };
        root = root.child(
            callout
                .title("Agent Configuration Result")
                .description(msg.clone())
                .role("status")
                .on_close(|st: &mut AppState| {
                    st.last_agent_patch_msg = None;
                })
                .build(k)
                .key("agents-patch-status"),
        );
    }

    // ── Split Layout: Left Catalog List (1.15) | Right Selected Inspector (1.0)
    let left_pane = build_agent_list_pane(s, k, t, &filtered, selected, total_count);
    let right_pane = build_agent_inspector_pane(s, k, t, selected);

    let split = row()
        .key("agents-split")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .gap(14.0)
        .child(left_pane)
        .child(right_pane);

    root.child(split)
}

fn build_agent_list_pane(
    s: &AppState,
    k: &Kit,
    t: &KumoTokens,
    filtered: &[&AgentRowView],
    selected: Option<&AgentRowView>,
    total_count: usize,
) -> El {
    let selected_id = selected.map(|a| a.spec.id);

    let header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text("Agent Directory")
                .font(ty::CAPTION_SEMIBOLD)
                .color(t.text_subtle)
                .single_line(),
        )
        .child(
            text(format!("{} / {}", filtered.len(), total_count))
                .font(tabular(ty::CAPTION_MEDIUM))
                .color(t.text_subtle)
                .single_line(),
        );

    let body = if filtered.is_empty() {
        col()
            .key("agents-list-empty")
            .w_full()
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .center()
            .child(empty_state(
                k,
                t,
                "No matching coding agents",
                "Clear your filter to browse all 42 built-in coding agents, IDEs, and ACP backends.",
                Some(kumo_secondary_button(
                    k,
                    t,
                    "agents-clear-filter-btn",
                    "Clear Search",
                    ButtonSize::Sm,
                    |st: &mut AppState, tx: &mut Tx| {
                        tx.instant();
                        st.agent_filter.clear();
                    },
                )),
            ))
    } else {
        let mut list = col()
            .key("agents-list-scroll")
            .w_full()
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .gap(6.0);

        for agent in filtered {
            let is_selected = selected_id == Some(agent.spec.id);
            list = list.child(agent_list_row(
                k,
                t,
                agent,
                is_selected,
                !s.agent_filter.text.is_empty(),
            ));
        }
        list
    };

    fill_layer_card(t, "agents-list-card", 1.15, Some(header), body)
}

fn agent_list_row(
    k: &Kit,
    t: &KumoTokens,
    agent: &AgentRowView,
    selected: bool,
    _filtered_mode: bool,
) -> El {
    let id = agent.spec.id;
    let bg = if selected { t.brand_tint } else { t.base };
    let border = if selected { t.brand } else { t.hairline };

    let status_badge = if agent.configured_for_ur {
        status_pill(k, t, "Routed", StatusTone::Success)
    } else if agent.installed {
        status_pill(k, t, "Installed", StatusTone::Info)
    } else {
        Badge::new("Not Detected")
            .variant(BadgeVariant::Subtle)
            .build(k)
    };

    let mut top_row = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            row()
                .items_center()
                .gap(7.0)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(
                    text(agent.spec.name)
                        .font(ty::SECONDARY_SEMIBOLD)
                        .color(if selected {
                            t.brand_text
                        } else {
                            t.text_strong
                        })
                        .truncate(),
                )
                .child(category_pill(k, t, agent.spec.category)),
        )
        .child(row().items_center().gap(6.0).child(status_badge));

    if agent.spec.supports_acp {
        top_row = top_row.child(
            Badge::new("ACP")
                .mono()
                .variant(BadgeVariant::Accent)
                .build(k),
        );
    }

    let bottom_row = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(10.0)
        .child(
            text(agent.spec.description)
                .font(ty::CAPTION)
                .color(t.text_subtle)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .child(
            Badge::new(agent.spec.preferred_wire_format.as_str())
                .mono()
                .variant(BadgeVariant::Neutral)
                .build(k),
        );

    col()
        .key(format!("agent-row-{id}"))
        .role("button")
        .focusable(true)
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(6.0)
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
            st.selected_agent_id = Some(id.to_string());
        })
        .child(top_row)
        .child(bottom_row)
}

fn build_agent_inspector_pane(
    s: &AppState,
    k: &Kit,
    t: &KumoTokens,
    selected: Option<&AgentRowView>,
) -> El {
    let Some(agent) = selected else {
        return fill_layer_card(
            t,
            "agent-inspector-card",
            1.0,
            Some(
                text("Agent Inspector")
                    .font(ty::CAPTION_SEMIBOLD)
                    .color(t.text_subtle),
            ),
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .center()
                .child(empty_state(
                    k,
                    t,
                    "Select an agent",
                    "Choose any coding agent from the directory to inspect configuration snippets and one-click setup.",
                    None,
                )),
        );
    };

    let spec = agent.spec;
    let agent_id_str = spec.id.to_string();
    let patch_tone = if spec.supports_auto_patch {
        StatusTone::Brand
    } else {
        StatusTone::Neutral
    };
    let patch_label = if spec.supports_auto_patch {
        "Auto-Patchable"
    } else {
        "Manual Guide"
    };

    let header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            row()
                .items_center()
                .gap(8.0)
                .shrink()
                .min_w(0.0)
                .child(
                    text("Agent Inspector")
                        .font(ty::CAPTION_SEMIBOLD)
                        .color(t.text_subtle)
                        .single_line(),
                )
                .child(
                    Badge::new(spec.id)
                        .mono()
                        .variant(BadgeVariant::Subtle)
                        .build(k),
                ),
        )
        .child(status_pill(k, t, patch_label, patch_tone));

    // Title & status badges
    let mut badges_row = row()
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(6.0)
        .child(category_pill(k, t, spec.category))
        .child(
            Badge::new(spec.preferred_wire_format.as_str())
                .mono()
                .variant(BadgeVariant::Neutral)
                .build(k),
        );

    if agent.configured_for_ur {
        badges_row = badges_row.child(status_pill(k, t, "Routed to UR", StatusTone::Success));
    } else if agent.installed {
        badges_row = badges_row.child(status_pill(k, t, "Installed Locally", StatusTone::Info));
    } else {
        badges_row = badges_row.child(status_pill(k, t, "Not Detected", StatusTone::Neutral));
    }
    if spec.supports_acp {
        badges_row = badges_row.child(status_pill(k, t, "ACP Capable", StatusTone::Brand));
    }

    let title_section = col()
        .w_full()
        .gap(6.0)
        .child(text(spec.name).font(ty::H3).color(t.text_strong))
        .child(badges_row)
        .child(
            text(spec.description)
                .font(ty::SECONDARY)
                .color(t.text_subtle)
                .wrap()
                .w_full(),
        );

    // Metadata description list
    let binary_display = agent
        .binary_path
        .as_deref()
        .unwrap_or("Not detected on local PATH / Applications");
    let config_path_display = agent
        .snippet
        .target_path
        .as_deref()
        .or(spec.config_path_template)
        .unwrap_or("Environment / Manual IDE Settings");

    let mut details = DescriptionList::new()
        .key(format!("agent-meta-{}", spec.id))
        .label(format!("{} metadata", spec.name))
        .control_size(ControlSize::Small)
        .label_width(110.0)
        .item_mono("Binary / App", binary_display)
        .item_mono("Config Path", config_path_display)
        .item_mono("Wire Format", spec.preferred_wire_format.as_str());

    if let Some(launch) = agent
        .snippet
        .launch_command
        .as_deref()
        .or(spec.launch_command)
    {
        details = details.item_mono("Launch Cmd", launch);
    }

    let meta_box = col()
        .w_full()
        .padding(12.0)
        .radius(k.radius.md)
        .continuous_corners()
        .fill(t.elevated)
        .border(1.0, t.hairline)
        .child(details.build(k));

    // Action Bar: Auto-Configure | Preview Dry-Run | Copy Shell Env
    let auto_cfg_btn = if spec.supports_auto_patch {
        let id = agent_id_str.clone();
        let name = spec.name;
        kumo_primary_button(
            k,
            t,
            format!("agent-auto-cfg-{}", spec.id),
            "Auto-Configure",
            ButtonSize::Sm,
            move |st: &mut AppState| {
                st.send_cmd(BackendCommand::SetupAgent {
                    agent_id: id.clone(),
                    dry_run: false,
                    model: None,
                });
                st.push_toast(
                    format!("Patching {name}"),
                    Some("Writing atomic config with .ur.bak backup.".to_string()),
                    StatusTone::Info,
                );
            },
        )
    } else {
        disabled_action_button(
            k,
            t,
            format!("agent-auto-cfg-disabled-{}", spec.id),
            "Auto-Configure",
            true,
        )
    };

    let dry_run_btn = if spec.supports_auto_patch {
        let id = agent_id_str.clone();
        let name = spec.name;
        kumo_secondary_button(
            k,
            t,
            format!("agent-dry-run-{}", spec.id),
            "Preview Dry-Run",
            ButtonSize::Sm,
            move |st: &mut AppState| {
                st.send_cmd(BackendCommand::SetupAgent {
                    agent_id: id.clone(),
                    dry_run: true,
                    model: None,
                });
                st.push_toast(
                    format!("Dry-run preview for {name}"),
                    Some("Computing diff without touching files.".to_string()),
                    StatusTone::Neutral,
                );
            },
        )
    } else {
        disabled_action_button(
            k,
            t,
            format!("agent-dry-run-disabled-{}", spec.id),
            "Preview Dry-Run",
            false,
        )
    };

    let shell_copy_key = format!("agent-shell-copy-{}", spec.id);
    let shell_exports = agent.snippet.shell_exports.clone();
    let shell_copy_key_cb = shell_copy_key.clone();
    let shell_btn_label = if s.is_copied(&shell_copy_key) {
        "Copied Shell Env"
    } else {
        "Copy Shell Env"
    };
    let copy_shell_btn = kumo_secondary_button(
        k,
        t,
        format!("agent-copy-shell-btn-{}", spec.id),
        shell_btn_label,
        ButtonSize::Sm,
        move |st: &mut AppState, tx: &mut Tx| {
            tx.copy(shell_exports.clone());
            st.mark_copied(shell_copy_key_cb.clone());
            st.push_toast(
                "Shell environment copied",
                Some("Paste into your terminal or shell rc file.".to_string()),
                StatusTone::Success,
            );
        },
    );

    let actions_row = row()
        .key(format!("agent-actions-{}", spec.id))
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .child(auto_cfg_btn)
        .child(dry_run_btn)
        .child(copy_shell_btn);

    // Shell Exports CodeView
    let shell_section = col()
        .w_full()
        .gap(6.0)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .child(
                    text("Shell Environment Exports")
                        .font(ty::CAPTION_SEMIBOLD)
                        .color(t.text_default),
                )
                .child(
                    Badge::new("bash")
                        .mono()
                        .variant(BadgeVariant::Subtle)
                        .build(k),
                ),
        )
        .child(
            CodeView::new(&agent.snippet.shell_exports)
                .key(format!("agent-shell-code-{}", spec.id))
                .label(format!("{} shell exports", spec.name))
                .language("bash")
                .line_numbers(true)
                .wrap(true)
                .max_height(145.0)
                .scroll_bar(true)
                .style(ty::MONO_SM)
                .build(k),
        );

    // Config File Preview CodeView
    let (cfg_lang, cfg_badge) = config_format_lang(agent.snippet.format);
    let cfg_copy_key = format!("agent-cfg-copy-{}", spec.id);
    let cfg_preview_copy = agent.snippet.config_preview.clone();
    let cfg_copy_key_cb = cfg_copy_key.clone();
    let cfg_copy_label = if s.is_copied(&cfg_copy_key) {
        "Copied"
    } else {
        "Copy Snippet"
    };

    let config_code = if let Some(lang) = cfg_lang {
        CodeView::new(&agent.snippet.config_preview)
            .key(format!("agent-cfg-code-{}", spec.id))
            .label(format!("{} configuration snippet", spec.name))
            .language(lang)
            .line_numbers(true)
            .wrap(true)
            .max_height(210.0)
            .scroll_bar(true)
            .style(ty::MONO_SM)
            .build(k)
    } else {
        CodeView::new(&agent.snippet.config_preview)
            .key(format!("agent-cfg-code-{}", spec.id))
            .label(format!("{} configuration guide", spec.name))
            .line_numbers(false)
            .wrap(true)
            .max_height(210.0)
            .scroll_bar(true)
            .style(ty::MONO_SM)
            .build(k)
    };

    let config_section = col()
        .w_full()
        .gap(6.0)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    row()
                        .items_center()
                        .gap(6.0)
                        .child(
                            text("Configuration File Snippet")
                                .font(ty::CAPTION_SEMIBOLD)
                                .color(t.text_default),
                        )
                        .child(
                            Badge::new(cfg_badge)
                                .mono()
                                .variant(BadgeVariant::Subtle)
                                .build(k),
                        ),
                )
                .child(kumo_secondary_button(
                    k,
                    t,
                    format!("agent-copy-cfg-btn-{}", spec.id),
                    cfg_copy_label,
                    ButtonSize::Sm,
                    move |st: &mut AppState, tx: &mut Tx| {
                        tx.copy(cfg_preview_copy.clone());
                        st.mark_copied(cfg_copy_key_cb.clone());
                    },
                )),
        )
        .child(config_code);

    // Setup notes
    let instructions = col()
        .w_full()
        .gap(4.0)
        .padding(10.0)
        .radius(k.radius.md)
        .continuous_corners()
        .fill(t.elevated)
        .border(1.0, t.hairline)
        .child(
            text("Setup Notes")
                .font(ty::CAPTION_SEMIBOLD)
                .color(t.text_default),
        )
        .child(
            text(&agent.snippet.instructions)
                .font(ty::CAPTION)
                .color(t.text_subtle)
                .wrap()
                .w_full(),
        );

    let scroll_body = col()
        .key(format!("agent-inspector-scroll-{}", spec.id))
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .gap(14.0)
        .child(title_section)
        .child(meta_box)
        .child(actions_row)
        .child(shell_section)
        .child(config_section)
        .child(instructions);

    fill_layer_card(t, "agent-inspector-card", 1.0, Some(header), scroll_body)
}

fn category_short_label(category: AgentCategory) -> &'static str {
    match category {
        AgentCategory::CliCoder => "CLI Coder",
        AgentCategory::IdeExtension => "IDE Extension",
        AgentCategory::DesktopIde => "Desktop IDE",
        AgentCategory::AgentFramework => "Agent Framework",
        AgentCategory::CloudAgent => "Cloud Agent",
        AgentCategory::AcpBackend => "ACP",
    }
}

fn category_pill(k: &Kit, t: &KumoTokens, category: AgentCategory) -> El {
    let (bg, fg) = match category {
        AgentCategory::CliCoder => (t.brand_tint, t.brand_text),
        AgentCategory::IdeExtension => (t.info_tint, t.info_text),
        AgentCategory::DesktopIde => (t.orange_tint, t.orange_text),
        AgentCategory::AgentFramework => (t.success_tint, t.success_text),
        AgentCategory::CloudAgent => (t.warning_tint, t.warning_text),
        AgentCategory::AcpBackend => (t.tint, t.text_default),
    };
    Badge::new(category_short_label(category))
        .colors(bg, fg, Some(t.hairline))
        .build(k)
}

fn config_format_lang(format: ConfigFormat) -> (Option<&'static str>, &'static str) {
    match format {
        ConfigFormat::Json => (Some("json"), "JSON"),
        ConfigFormat::Toml => (Some("toml"), "TOML"),
        ConfigFormat::Yaml => (Some("yaml"), "YAML"),
        ConfigFormat::Env => (Some("bash"), "ENV"),
        ConfigFormat::ManualGuide => (None, "GUIDE"),
    }
}

fn disabled_action_button(
    k: &Kit,
    t: &KumoTokens,
    key: String,
    label: &str,
    primary_style: bool,
) -> El {
    let (fill, border, fg) = if primary_style {
        (t.fill, t.hairline, t.text_placeholder)
    } else {
        (t.recessed, t.hairline, t.text_placeholder)
    };
    row()
        .key(key)
        .role("button")
        .label(label)
        .disabled(true)
        .h(ButtonSize::Sm.height())
        .px(ButtonSize::Sm.px())
        .center()
        .radius(k.radius.md)
        .continuous_corners()
        .fill(fill)
        .border(1.0, border)
        .child(
            text(label)
                .font(ButtonSize::Sm.text_style())
                .color(fg)
                .single_line(),
        )
}

/// Full-height Cloudflare Kumo two-layer `LayerCard` variant with `.grow(weight).min_h(0.0)`
/// preserved across both tray and inner layers so internal scroll viewports stay bounded.
fn fill_layer_card(
    t: &KumoTokens,
    key: &str,
    grow_weight: f32,
    header: Option<El>,
    body: El,
) -> El {
    const OUTER_RADIUS: f32 = 12.0;
    const TRAY_PADDING: f32 = 4.0;
    let inner_radius = motion::concentric_radius(OUTER_RADIUS, TRAY_PADDING);

    let mut outer = col()
        .key(key)
        .grow(grow_weight)
        .min_w(0.0)
        .min_h(0.0)
        .h_full()
        .fill(t.elevated)
        .radius(OUTER_RADIUS)
        .continuous_corners()
        .border(1.0, t.hairline)
        .padding(TRAY_PADDING);

    if let Some(hdr) = header {
        outer = outer.child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .px(10.0)
                .pt(5.0)
                .pb(7.0)
                .child(hdr),
        );
    }

    let inner = col()
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .fill(t.base)
        .radius(inner_radius)
        .continuous_corners()
        .border(1.0, t.line)
        .box_shadow(Shadow {
            y: 1.0,
            blur: 2.0,
            color: t.shadow_ambient,
            ..Shadow::default()
        })
        .padding(14.0)
        .child(body);

    outer.child(inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{kumo_kit, kumo_tokens};
    use rune::{Cx, Env, Runtime, el};

    #[test]
    fn agents_view_renders_cleanly_in_light_and_dark_modes_and_switches_selection() {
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
                (1280.0, 820.0),
                Env::new(dark, 2.0),
            );
            rt.frame(0.0);
            assert!(
                rt.duplicate_keys().is_empty(),
                "duplicate keys: {:?}",
                rt.duplicate_keys()
            );
            assert!(rt.find("agent-row-claude-code").is_some());
            assert!(rt.find("agent-row-codex").is_some());

            rt.click("agent-row-codex");
            assert_eq!(rt.state.selected_agent_id.as_deref(), Some("codex"));
        }
    }
}
