//! Appearance, Server Binding, Claude Code Router Migration & Live JSON Editor (`views/settings.rs`).
//!
//! Controls light/dark/system Kumo appearance (syncing native window chrome via
//! `tx.set_color_scheme`), gateway host/port binding, Web Console launch, one-click
//! migration from `~/.claude-code-router/config.json`, and a syntax-highlighted live
//! `config.json` editor with schema validation and hot reload.

use rune::{ColorScheme, El, ScrollSpec, Tx, col, el, row, text};
use rune_kit::{
    Badge, BadgeVariant, Callout, CodeEditor, Divider, Field, Kit, SegmentedControl, TextInput,
};
use ur_core::UltimateConfig;

use crate::components::{
    ButtonSize, StatusTone, kumo_ghost_button, kumo_primary_button, kumo_secondary_button,
    layer_card, section_header, status_pill,
};
use crate::state::{AppState, BackendCommand};
use crate::theme::{KumoTokens, tabular, ty};

const CCR_MIGRATION_ITEMS: &[(&str, &str)] = &[
    (
        "Providers",
        "Imports base URLs, API keys, custom headers, and model catalogs into UltimateConfig.providers.",
    ),
    (
        "Router.{default, think, longContext, background, webSearch, image}",
        "Maps all 6 CCR automatic routing scenarios and longContextThreshold cleanly into scenarios.",
    ),
    (
        "${ENV_VAR} Interpolation",
        "Preserves environment variable references safely and resolves them at load without leaking secrets.",
    ),
    (
        "CUSTOM_ROUTER_PATH",
        "Carries over custom JavaScript/JSON routing hooks to scenarios.custom_router_path.",
    ),
];

/// Render the Appearance, Server Config, CCR Migration & Live JSON Editor studio view.
pub fn view(s: &AppState, k: &Kit, t: &KumoTokens, _layer: &mut Vec<El>) -> El {
    let rev_short = if s.config_revision.is_empty() {
        "local".to_string()
    } else {
        s.config_revision.chars().take(12).collect()
    };

    let sync_pill = if s.settings_dirty {
        status_pill(k, t, "Unsaved Edits", StatusTone::Warning)
    } else {
        status_pill(k, t, "Config Synced", StatusTone::Success)
    };

    let header = section_header(
        k,
        t,
        "Settings & Configuration",
        "Appearance theme, embedded gateway host binding, Claude Code Router migration, and live config.json editing.",
        Some(
            row()
                .items_center()
                .gap(8.0)
                .child(
                    Badge::new(format!("rev:{rev_short}"))
                        .mono()
                        .variant(BadgeVariant::Subtle)
                        .build(k),
                )
                .child(sync_pill),
        ),
    );

    let top_grid = row()
        .key("settings-top-grid")
        .w_full()
        .items_start()
        .gap(16.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(appearance_server_card(s, k, t)),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(ccr_migration_card(s, k, t)),
        );

    let editor_card = live_config_editor_card(s, k, t);

    let scroll = col()
        .key("settings-scroll")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .gap(18.0)
        .pb(24.0)
        .child(header)
        .child(top_grid)
        .child(editor_card);

    col()
        .key("settings-view")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .child(scroll)
}

fn appearance_server_card(s: &AppState, k: &Kit, t: &KumoTokens) -> El {
    let srv = &s.config.server;
    let theme_idx = match s.theme_override {
        None => 0,
        Some(false) => 1,
        Some(true) => 2,
    };

    let card_header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text("Appearance & Gateway Server")
                .font(ty::CAPTION_SEMIBOLD)
                .color(t.text_subtle),
        )
        .child(
            Badge::new(s.gateway_base_url())
                .mono()
                .variant(BadgeVariant::Neutral)
                .build(k),
        );

    let theme_picker = SegmentedControl::new(&["System", "Light", "Dark"], Some(theme_idx))
        .key("settings-theme-segmented")
        .label("Appearance theme")
        .fit()
        .on_pick(|st: &mut AppState, idx: usize, tx: &mut Tx| {
            tx.instant();
            match idx {
                1 => {
                    st.theme_override = Some(false);
                    tx.set_color_scheme(ColorScheme::Light);
                }
                2 => {
                    st.theme_override = Some(true);
                    tx.set_color_scheme(ColorScheme::Dark);
                }
                _ => {
                    st.theme_override = None;
                    tx.set_color_scheme(ColorScheme::System);
                }
            }
        })
        .build(k);

    let appearance_row = row()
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
                .child(
                    text("Studio Theme")
                        .font(ty::SECONDARY_MEDIUM)
                        .color(t.text_strong),
                )
                .child(
                    text("Switches Kumo Light/Dark tokens and native macOS/Linux window chrome.")
                        .font(ty::CAPTION)
                        .color(t.text_subtle)
                        .wrap()
                        .w_full(),
                ),
        )
        .child(theme_picker);

    let bind_row = row()
        .w_full()
        .gap(12.0)
        .child(
            col().grow(1.4).min_w(0.0).child(
                Field::new()
                    .label("Bind Host")
                    .suffix("Default 127.0.0.1 (loopback only)")
                    .control(
                        TextInput::new(&s.host_edit)
                            .label("Gateway bind host")
                            .placeholder("127.0.0.1")
                            .width(None)
                            .on_edit(|st: &mut AppState| &mut st.host_edit)
                            .build(k)
                            .key("settings-host-input"),
                    )
                    .build(k),
            ),
        )
        .child(
            col().grow(1.0).min_w(0.0).child(
                Field::new()
                    .label("Bind Port")
                    .suffix("CCR default 3456")
                    .control(
                        TextInput::new(&s.port_edit)
                            .label("Gateway bind port")
                            .placeholder("3456")
                            .width(None)
                            .on_edit(|st: &mut AppState| &mut st.port_edit)
                            .build(k)
                            .key("settings-port-input"),
                    )
                    .build(k),
            ),
        );

    let mcp_on = srv.enable_mcp || s.status.mcp_enabled;
    let a2a_on = srv.enable_a2a || s.status.a2a_enabled;
    let web_on = srv.enable_web_console;

    let capabilities_row = row()
        .key("settings-server-capabilities")
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .child(status_pill(
            k,
            t,
            if mcp_on {
                "MCP Enabled"
            } else {
                "MCP Disabled"
            },
            if mcp_on {
                StatusTone::Success
            } else {
                StatusTone::Neutral
            },
        ))
        .child(status_pill(
            k,
            t,
            if a2a_on {
                "A2A Enabled"
            } else {
                "A2A Disabled"
            },
            if a2a_on {
                StatusTone::Info
            } else {
                StatusTone::Neutral
            },
        ))
        .child(status_pill(
            k,
            t,
            if web_on {
                "Web Console Enabled"
            } else {
                "Web Console Disabled"
            },
            if web_on {
                StatusTone::Brand
            } else {
                StatusTone::Neutral
            },
        ));

    let actions = row()
        .w_full()
        .items_center()
        .justify_between()
        .flex_wrap()
        .gap(8.0)
        .pt(2.0)
        .child(kumo_secondary_button(
            k,
            t,
            "settings-apply-server-btn",
            "Apply Host & Port",
            ButtonSize::Sm,
            |st: &mut AppState| {
                let host = st.host_edit.text.trim().to_string();
                if host.is_empty() {
                    st.settings_error = Some("Gateway bind host cannot be empty.".to_string());
                    return;
                }
                let port_raw = st.port_edit.text.trim();
                let port = match port_raw.parse::<u16>() {
                    Ok(p) if p > 0 => p,
                    _ => {
                        st.settings_error = Some(format!(
                            "Invalid bind port '{port_raw}': expected integer in 1..=65535."
                        ));
                        return;
                    }
                };
                st.config.server.host = host.clone();
                st.config.server.port = port;
                st.gateway_host = host;
                st.gateway_port = port;
                match serde_json::to_string_pretty(&st.config) {
                    Ok(json) => {
                        st.config_editor.replace_text(json.clone());
                        st.settings_dirty = false;
                        st.settings_error = None;
                        st.send_cmd(BackendCommand::SaveRawConfigJson(json));
                        st.push_toast(
                            "Server binding saved",
                            Some(format!(
                                "Gateway endpoint configured at {}",
                                st.gateway_base_url()
                            )),
                            StatusTone::Success,
                        );
                    }
                    Err(err) => {
                        st.settings_error = Some(format!("Failed to serialize config: {err}"));
                    }
                }
            },
        ))
        .child(kumo_primary_button(
            k,
            t,
            "settings-open-web-console-btn",
            "Open Web Console",
            ButtonSize::Sm,
            |st: &mut AppState, tx: &mut Tx| {
                let url = format!("{}/ui", st.gateway_base_url());
                let _ = tx.open_url(&url);
                st.push_toast("Opening Web Console", Some(url), StatusTone::Info);
            },
        ));

    let body = col()
        .w_full()
        .gap(14.0)
        .child(appearance_row)
        .child(Divider::horizontal().build(k))
        .child(bind_row)
        .child(capabilities_row)
        .child(actions);

    layer_card(t, Some(card_header), body)
}

fn ccr_migration_card(s: &AppState, k: &Kit, t: &KumoTokens) -> El {
    let card_header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text("Import from Claude Code Router")
                .font(ty::CAPTION_SEMIBOLD)
                .color(t.text_subtle),
        )
        .child(
            Badge::new("CCR v1/v2/v3")
                .mono()
                .variant(BadgeVariant::Accent)
                .build(k),
        );

    let path_field = Field::new()
        .label("CCR Config Path")
        .suffix("Defaults to ~/.claude-code-router/config.json when left blank.")
        .control(
            TextInput::new(&s.ccr_import_path)
                .label("Claude Code Router config file path")
                .placeholder("~/.claude-code-router/config.json")
                .clear_button()
                .width(None)
                .on_edit(|st: &mut AppState| &mut st.ccr_import_path)
                .build(k)
                .key("settings-ccr-path-input"),
        )
        .build(k);

    let mut checklist = col().key("settings-ccr-checklist").w_full().gap(7.0);
    for (idx, (title, detail)) in CCR_MIGRATION_ITEMS.iter().enumerate() {
        checklist = checklist.child(
            row()
                .key(format!("ccr-item-{idx}"))
                .w_full()
                .items_start()
                .gap(8.0)
                .child(
                    row()
                        .pt(6.0)
                        .child(el().size(5.0, 5.0).radius(999.0).fill(t.brand)),
                )
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(1.0)
                        .child(
                            text(*title)
                                .font(ty::MONO_SM)
                                .color(t.text_strong)
                                .wrap()
                                .w_full(),
                        )
                        .child(
                            text(*detail)
                                .font(ty::CAPTION)
                                .color(t.text_subtle)
                                .wrap()
                                .w_full(),
                        ),
                ),
        );
    }

    let import_footer = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(10.0)
        .pt(2.0)
        .child(
            text("Non-destructive: merges imported accounts & scenarios into SQLite.")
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
            "settings-import-ccr-btn",
            "Import CCR Config",
            ButtonSize::Base,
            |st: &mut AppState| {
                let path = trimmed_opt(&st.ccr_import_path.text);
                let display_path = path
                    .as_deref()
                    .unwrap_or("~/.claude-code-router/config.json")
                    .to_string();
                st.send_cmd(BackendCommand::ImportCcrConfig(path));
                st.push_toast(
                    "Importing Claude Code Router config",
                    Some(format!(
                        "Reading {display_path} and mapping Providers + Router."
                    )),
                    StatusTone::Info,
                );
            },
        ));

    let body = col()
        .w_full()
        .gap(12.0)
        .child(path_field)
        .child(
            col()
                .w_full()
                .padding(10.0)
                .gap(6.0)
                .radius(k.radius.md)
                .continuous_corners()
                .fill(t.elevated)
                .border(1.0, t.hairline)
                .child(
                    text("What Gets Migrated Automatically")
                        .font(ty::CAPTION_SEMIBOLD)
                        .color(t.text_default),
                )
                .child(checklist),
        )
        .child(import_footer);

    layer_card(t, Some(card_header), body)
}

fn live_config_editor_card(s: &AppState, k: &Kit, t: &KumoTokens) -> El {
    let line_count = s.config_editor.text.lines().count().max(1);
    let byte_count = s.config_editor.text.len();

    let card_header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            row()
                .items_center()
                .gap(8.0)
                .child(
                    text("Live config.json Editor")
                        .font(ty::CAPTION_SEMIBOLD)
                        .color(t.text_subtle),
                )
                .child(
                    Badge::new("JSON")
                        .mono()
                        .variant(BadgeVariant::Subtle)
                        .build(k),
                ),
        )
        .child(
            text(format!("{line_count} lines · {byte_count} bytes"))
                .font(tabular(ty::MONO_SM))
                .color(t.text_subtle),
        );

    let mut body = col().w_full().gap(12.0);

    if let Some(err) = &s.settings_error {
        body = body.child(
            Callout::danger()
                .title("Configuration Validation Error")
                .description(err.clone())
                .role("alert")
                .on_close(|st: &mut AppState| {
                    st.settings_error = None;
                })
                .build(k)
                .key("settings-error-banner"),
        );
    }

    let editor = CodeEditor::new(&s.config_editor)
        .key("settings-config-json-editor")
        .label("Ultimate Router config.json")
        .language("json")
        .height(340.0)
        .tab_width(2)
        .line_numbers(true)
        .scroll_bar(true)
        .style(ty::MONO_SM)
        .invalid(s.settings_error.is_some())
        .on_edit(|st: &mut AppState| &mut st.config_editor)
        .on_change(|st: &mut AppState, _tx: &mut Tx| {
            st.settings_dirty = true;
            st.settings_error = None;
        })
        .build(k);

    let footer = row()
        .w_full()
        .items_center()
        .justify_between()
        .flex_wrap()
        .gap(10.0)
        .child(
            text("Validated against UltimateConfig schema before atomic SQLite persistence and gateway reload.")
                .font(ty::CAPTION)
                .color(t.text_subtle)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .child(
            row()
                .items_center()
                .gap(8.0)
                .child(kumo_ghost_button(
                    k,
                    t,
                    "settings-revert-json-btn",
                    "Revert",
                    ButtonSize::Base,
                    |st: &mut AppState, tx: &mut Tx| {
                        tx.instant();
                        if let Ok(pretty) = serde_json::to_string_pretty(&st.config) {
                            st.config_editor.replace_text(pretty);
                        }
                        st.settings_dirty = false;
                        st.settings_error = None;
                    },
                ))
                .child(kumo_secondary_button(
                    k,
                    t,
                    "settings-format-json-btn",
                    "Format JSON",
                    ButtonSize::Base,
                    |st: &mut AppState, tx: &mut Tx| {
                        tx.instant();
                        match serde_json::from_str::<serde_json::Value>(&st.config_editor.text) {
                            Ok(val) => match serde_json::to_string_pretty(&val) {
                                Ok(pretty) => {
                                    st.config_editor.replace_text(pretty);
                                    st.settings_error = None;
                                    st.push_toast(
                                        "JSON formatted",
                                        Some("Pretty-printed with 2-space indentation.".to_string()),
                                        StatusTone::Success,
                                    );
                                }
                                Err(err) => {
                                    st.settings_error =
                                        Some(format!("Failed to format JSON: {err}"));
                                }
                            },
                            Err(err) => {
                                st.settings_error = Some(format!("JSON syntax error: {err}"));
                            }
                        }
                    },
                ))
                .child(kumo_primary_button(
                    k,
                    t,
                    "settings-save-reload-btn",
                    "Save & Reload Config",
                    ButtonSize::Base,
                    |st: &mut AppState| {
                        let raw = st.config_editor.text.clone();
                        match UltimateConfig::from_json_str(&raw) {
                            Ok(parsed) => {
                                let formatted = serde_json::to_string_pretty(&parsed)
                                    .unwrap_or_else(|_| raw.clone());
                                st.config = parsed;
                                st.gateway_host = st.config.server.host.clone();
                                st.gateway_port = st.config.server.port;
                                st.settings_dirty = false;
                                st.settings_error = None;
                                st.config_editor.replace_text(formatted.clone());
                                st.sync_scenario_edits();
                                st.send_cmd(BackendCommand::SaveRawConfigJson(formatted));
                                st.push_toast(
                                    "Configuration saved & reloaded",
                                    Some("Live router state synchronized with config.json.".to_string()),
                                    StatusTone::Success,
                                );
                            }
                            Err(err) => {
                                st.settings_error = Some(err.to_string());
                                st.push_toast(
                                    "Config validation failed",
                                    Some("Fix the JSON error shown above before saving.".to_string()),
                                    StatusTone::Danger,
                                );
                            }
                        }
                    },
                )),
        );

    body = body.child(editor).child(footer);
    layer_card(t, Some(card_header), body)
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
    fn settings_view_renders_formats_json_and_validates_errors() {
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
                (1280.0, 1120.0),
                Env::new(dark, 2.0),
            );
            rt.frame(0.0);
            assert!(
                rt.duplicate_keys().is_empty(),
                "duplicate keys: {:?}",
                rt.duplicate_keys()
            );

            // Format minified JSON cleanly
            rt.state.config_editor.replace_text(r#"{"version":1}"#);
            rt.frame(0.1);
            rt.click("settings-format-json-btn");
            assert!(rt.state.settings_error.is_none());
            assert!(rt.state.config_editor.text.contains("\n"));

            // Invalid JSON triggers error banner without crashing
            rt.state.config_editor.replace_text("{ invalid json");
            rt.frame(0.2);
            rt.click("settings-save-reload-btn");
            assert!(rt.state.settings_error.is_some());
            rt.frame(0.3);
            assert!(rt.duplicate_keys().is_empty());

            // Revert restores valid JSON and clears error
            rt.click("settings-revert-json-btn");
            assert!(rt.state.settings_error.is_none());
            assert!(!rt.state.settings_dirty);
        }
    }
}
