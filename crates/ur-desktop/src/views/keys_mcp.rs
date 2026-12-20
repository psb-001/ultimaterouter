//! Client API Keys, ToolHub MCP / A2A Endpoints & FTS5 Context Archive (`views/keys_mcp.rs`).
//!
//! Scoped gateway client API key management (with RPM & daily USD budget guardrails and
//! one-time secret reveal modal), copyable Streamable HTTP/SSE/Stdio MCP & A2A endpoints,
//! built-in MCP tool catalog, and SQLite FTS5 BM25 Context Archive search.

use rune::{Align, El, ScrollSpec, Tx, col, row, text};
use rune_kit::{Badge, BadgeVariant, Callout, Dialog, Divider, Field, Kit, TextInput};
use ur_storage::ContextArchiveHit;

use crate::components::{
    ButtonSize, StatusTone, empty_state, kumo_danger_button, kumo_primary_button,
    kumo_secondary_button, layer_card, provider_icon_el, section_header, status_pill,
};
use crate::state::{AppState, BackendCommand, UiKeySummary, format_cost_usd};
use crate::theme::{KumoTokens, tabular, ty};

struct McpToolMeta {
    name: &'static str,
    purpose: &'static str,
}

const BUILTIN_MCP_TOOLS: &[McpToolMeta] = &[
    McpToolMeta {
        name: "ur_status",
        purpose: "Gateway health, uptime, active upstreams",
    },
    McpToolMeta {
        name: "ur_search_providers",
        purpose: "Search 574 built-in AI providers",
    },
    McpToolMeta {
        name: "ur_list_models",
        purpose: "List live routed models & combos",
    },
    McpToolMeta {
        name: "ur_simulate_route",
        purpose: "Dry-run routing decision & trace",
    },
    McpToolMeta {
        name: "ur_search_context_archive",
        purpose: "FTS5 BM25 full-text session search",
    },
    McpToolMeta {
        name: "ur_list_agents",
        purpose: "Inspect 42 coding agents & patch status",
    },
    McpToolMeta {
        name: "ur_usage_summary",
        purpose: "24h token spend & cache efficiency",
    },
    McpToolMeta {
        name: "ur_health_check",
        purpose: "Circuit breaker & quota health probe",
    },
];

/// Render the Client API Keys, MCP / A2A & FTS5 Context Archive studio view.
pub fn view(s: &AppState, k: &Kit, t: &KumoTokens, layer: &mut Vec<El>) -> El {
    let active_keys = s.api_keys.iter().filter(|key| key.enabled).count();

    let header = section_header(
        k,
        t,
        "API Keys, MCP & Context Archive",
        "Issue scoped client credentials, copy MCP & A2A endpoints, and search local SQLite FTS5 session memory.",
        Some(
            row()
                .items_center()
                .gap(8.0)
                .child(status_pill(
                    k,
                    t,
                    &format!("{active_keys} Active Keys"),
                    if active_keys > 0 {
                        StatusTone::Success
                    } else {
                        StatusTone::Neutral
                    },
                ))
                .child(kumo_primary_button(
                    k,
                    t,
                    "keys-header-create-btn",
                    "+ Create API Key",
                    ButtonSize::Base,
                    |st: &mut AppState, tx: &mut Tx| {
                        tx.instant();
                        st.create_key_modal.open_new();
                    },
                )),
        ),
    );

    let keys_card = api_keys_card(s, k, t);

    let bottom_grid = row()
        .key("keys-mcp-bottom-grid")
        .w_full()
        .items_start()
        .gap(16.0)
        .child(col().grow(1.0).min_w(0.0).child(mcp_a2a_card(s, k, t)))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(context_archive_card(s, k, t)),
        );

    // Mount modal overlay into the shared shell overlay layer
    mount_create_key_modal(s, k, t, layer);

    let scroll = col()
        .key("keys-mcp-scroll")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .gap(18.0)
        .pb(24.0)
        .child(header)
        .child(keys_card)
        .child(bottom_grid);

    col()
        .key("keys-mcp-view")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .child(scroll)
}

fn api_keys_card(s: &AppState, k: &Kit, t: &KumoTokens) -> El {
    let card_header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text("Gateway Client API Keys")
                .font(ty::CAPTION_SEMIBOLD)
                .color(t.text_subtle),
        )
        .child(
            text(format!("{} issued", s.api_keys.len()))
                .font(tabular(ty::CAPTION_MEDIUM))
                .color(t.text_subtle),
        );

    let mut content = col().w_full().gap(12.0);

    // If a secret was freshly issued and the modal was dismissed without copying, keep a dismissible banner
    if !s.create_key_modal.open
        && let Some(secret) = s.create_key_modal.revealed_secret.clone()
    {
        content = content.child(secret_reveal_banner(s, k, t, &secret, "keys-inline-secret"));
    }

    if s.api_keys.is_empty() {
        content = content.child(empty_state(
            k,
            t,
            "No client API keys issued yet",
            "Create scoped gateway keys with per-key RPM rate limits and daily USD budgets for coding agents or CI jobs.",
            Some(kumo_primary_button(
                k,
                t,
                "keys-empty-create-btn",
                "+ Create API Key",
                ButtonSize::Sm,
                |st: &mut AppState, tx: &mut Tx| {
                    tx.instant();
                    st.create_key_modal.open_new();
                },
            )),
        ));
        return layer_card(t, Some(card_header), content);
    }

    let table_head = row()
        .key("keys-table-head")
        .w_full()
        .items_center()
        .gap(10.0)
        .px(10.0)
        .pb(8.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.hairline)
        .child(col_header("NAME", t).grow(1.2).min_w(0.0))
        .child(col_header("KEY PREFIX", t).w(148.0))
        .child(col_header("STATUS", t).w(82.0))
        .child(col_header("RPM LIMIT", t).w(84.0).align(Align::End))
        .child(col_header("DAILY CAP", t).w(84.0).align(Align::End))
        .child(col_header("REQUESTS", t).w(82.0).align(Align::End))
        .child(col_header("SPEND", t).w(78.0).align(Align::End))
        .child(col_header("ACTION", t).w(76.0).align(Align::End));

    let mut rows = col().key("keys-table-rows").w_full().gap(4.0);
    for (idx, key_item) in s.api_keys.iter().enumerate() {
        rows = rows.child(api_key_row(k, t, key_item, idx % 2 == 1));
    }

    content = content.child(table_head).child(rows);
    layer_card(t, Some(card_header), content)
}

fn api_key_row(k: &Kit, t: &KumoTokens, key_item: &UiKeySummary, striped: bool) -> El {
    let key_id = key_item.id.clone();
    let key_name = key_item.name.clone();
    let masked_prefix = format!("{}••••••••", key_item.key_prefix);
    let rpm_str = key_item
        .rpm_limit
        .map_or_else(|| "Unlimited".to_string(), |r| format!("{r} RPM"));
    let budget_str = key_item
        .daily_budget_usd
        .map_or_else(|| "Uncapped".to_string(), format_cost_usd);

    row()
        .key(format!("api-key-row-{}", key_item.id))
        .w_full()
        .items_center()
        .gap(10.0)
        .px(10.0)
        .py(8.0)
        .radius(k.radius.sm)
        .continuous_corners()
        .fill(if striped {
            t.elevated
        } else {
            rune::Color::TRANSPARENT
        })
        .child(
            col()
                .grow(1.2)
                .shrink()
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(&key_item.name)
                        .font(ty::SECONDARY_MEDIUM)
                        .color(t.text_strong)
                        .truncate(),
                )
                .child(
                    text(&key_item.id)
                        .font(ty::MONO_SM)
                        .color(t.text_subtle)
                        .truncate(),
                ),
        )
        .child(
            row().w(148.0).items_center().child(
                Badge::new(masked_prefix)
                    .mono()
                    .variant(BadgeVariant::Subtle)
                    .truncate()
                    .build(k),
            ),
        )
        .child(row().w(82.0).items_center().child(status_pill(
            k,
            t,
            if key_item.enabled {
                "Active"
            } else {
                "Disabled"
            },
            if key_item.enabled {
                StatusTone::Success
            } else {
                StatusTone::Neutral
            },
        )))
        .child(
            text(rpm_str)
                .font(tabular(ty::MONO_SM))
                .color(t.text_default)
                .w(84.0)
                .align(Align::End)
                .single_line(),
        )
        .child(
            text(budget_str)
                .font(tabular(ty::MONO_SM))
                .color(t.text_default)
                .w(84.0)
                .align(Align::End)
                .single_line(),
        )
        .child(
            text(format_u64_commas(key_item.total_requests))
                .font(tabular(ty::MONO_SM))
                .color(t.text_default)
                .w(82.0)
                .align(Align::End)
                .single_line(),
        )
        .child(
            text(format_cost_usd(key_item.total_cost_usd))
                .font(tabular(ty::MONO_MEDIUM))
                .color(t.text_strong)
                .w(78.0)
                .align(Align::End)
                .single_line(),
        )
        .child(row().w(76.0).justify_end().child(kumo_danger_button(
            k,
            t,
            format!("revoke-key-{}", key_item.id),
            "Revoke",
            ButtonSize::Sm,
            move |st: &mut AppState| {
                st.api_keys.retain(|item| item.id != key_id);
                st.send_cmd(BackendCommand::DeleteApiKey(key_id.clone()));
                st.push_toast(
                    format!("Revoked '{key_name}'"),
                    Some("Client API key removed from gateway store.".to_string()),
                    StatusTone::Warning,
                );
            },
        )))
}

fn mcp_a2a_card(s: &AppState, k: &Kit, t: &KumoTokens) -> El {
    let base = s.gateway_base_url();
    let mcp_on = s.config.server.enable_mcp || s.status.mcp_enabled;
    let a2a_on = s.config.server.enable_a2a || s.status.a2a_enabled;

    let card_header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text("ToolHub MCP & A2A Endpoints")
                .font(ty::CAPTION_SEMIBOLD)
                .color(t.text_subtle),
        )
        .child(
            row()
                .items_center()
                .gap(6.0)
                .child(status_pill(
                    k,
                    t,
                    if mcp_on { "MCP Ready" } else { "MCP Off" },
                    if mcp_on {
                        StatusTone::Success
                    } else {
                        StatusTone::Neutral
                    },
                ))
                .child(status_pill(
                    k,
                    t,
                    if a2a_on { "A2A Ready" } else { "A2A Off" },
                    if a2a_on {
                        StatusTone::Info
                    } else {
                        StatusTone::Neutral
                    },
                )),
        );

    let endpoints = [
        (
            "ep-mcp-http",
            "Streamable HTTP MCP",
            "POST / GET",
            format!("{base}/mcp"),
        ),
        (
            "ep-mcp-sse",
            "Legacy SSE Transport",
            "SSE",
            format!("{base}/mcp/sse"),
        ),
        (
            "ep-mcp-stdio",
            "Stdio Bridge Command",
            "CLI",
            "ur mcp".to_string(),
        ),
        (
            "ep-a2a-card",
            "A2A Agent Card",
            "JSON",
            format!("{base}/.well-known/agent.json"),
        ),
    ];

    let mut ep_col = col().key("mcp-endpoints-list").w_full().gap(8.0);
    for (copy_key, title, badge, value) in endpoints {
        ep_col = ep_col.child(endpoint_copy_row(s, k, t, copy_key, title, badge, value));
    }

    // 2-column grid of the 8 built-in MCP tools
    let mut tools_grid = col().key("mcp-tools-grid").w_full().gap(6.0);
    for pair in BUILTIN_MCP_TOOLS.chunks(2) {
        let mut r = row().w_full().gap(8.0);
        for tool in pair {
            r = r.child(
                col()
                    .key(format!("mcp-tool-{}", tool.name))
                    .grow(1.0)
                    .min_w(0.0)
                    .items_start()
                    .padding(10.0)
                    .gap(6.0)
                    .radius(k.radius.md)
                    .continuous_corners()
                    .fill(t.elevated)
                    .border(1.0, t.hairline)
                    .child(
                        row()
                            .items_center()
                            .max_w_full()
                            .h(20.0)
                            .px(7.0)
                            .radius(k.radius.sm)
                            .continuous_corners()
                            .fill(t.brand_tint)
                            .border(1.0, t.brand.alpha(if k.dark { 0.30 } else { 0.22 }))
                            .child(
                                text(tool.name)
                                    .font(ty::MONO_SM)
                                    .color(t.brand_text)
                                    .truncate(),
                            ),
                    )
                    .child(
                        text(tool.purpose)
                            .font(ty::CAPTION)
                            .color(t.text_subtle)
                            .w_full()
                            .truncate(),
                    ),
            );
        }
        tools_grid = tools_grid.child(r);
    }

    let body = col()
        .w_full()
        .gap(12.0)
        .child(ep_col)
        .child(Divider::horizontal().build(k))
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .child(
                    text("Built-in MCP Tools")
                        .font(ty::CAPTION_SEMIBOLD)
                        .color(t.text_default),
                )
                .child(
                    Badge::new("8 tools")
                        .mono()
                        .variant(BadgeVariant::Subtle)
                        .build(k),
                ),
        )
        .child(tools_grid);

    layer_card(t, Some(card_header), body)
}

fn endpoint_copy_row(
    s: &AppState,
    k: &Kit,
    t: &KumoTokens,
    copy_key: &'static str,
    title: &'static str,
    badge: &'static str,
    value: String,
) -> El {
    let copied = s.is_copied(copy_key);
    let value_cb = value.clone();

    row()
        .key(format!("row-{copy_key}"))
        .w_full()
        .items_center()
        .justify_between()
        .gap(10.0)
        .px(10.0)
        .py(8.0)
        .radius(k.radius.md)
        .continuous_corners()
        .fill(t.elevated)
        .border(1.0, t.hairline)
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(3.0)
                .child(
                    row()
                        .items_center()
                        .gap(6.0)
                        .child(
                            text(title)
                                .font(ty::CAPTION_SEMIBOLD)
                                .color(t.text_default)
                                .single_line(),
                        )
                        .child(
                            Badge::new(badge)
                                .mono()
                                .variant(BadgeVariant::Subtle)
                                .build(k),
                        ),
                )
                .child(
                    text(value)
                        .font(ty::MONO_SM)
                        .color(t.text_subtle)
                        .truncate(),
                ),
        )
        .child(kumo_secondary_button(
            k,
            t,
            format!("copy-{copy_key}"),
            if copied { "Copied" } else { "Copy" },
            ButtonSize::Sm,
            move |st: &mut AppState, tx: &mut Tx| {
                tx.copy(value_cb.clone());
                st.mark_copied(copy_key);
                st.push_toast(
                    format!("Copied {title}"),
                    Some(value_cb.clone()),
                    StatusTone::Success,
                );
            },
        ))
}

fn context_archive_card(s: &AppState, k: &Kit, t: &KumoTokens) -> El {
    let card_header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text("Context Archive (SQLite FTS5 Search)")
                .font(ty::CAPTION_SEMIBOLD)
                .color(t.text_subtle),
        )
        .child(
            text(format!("{} hits", s.archive_hits.len()))
                .font(tabular(ty::CAPTION_MEDIUM))
                .color(t.text_subtle),
        );

    let search_bar = row()
        .key("archive-search-bar")
        .w_full()
        .items_center()
        .gap(8.0)
        .child(
            col().grow(1.0).min_w(0.0).child(
                TextInput::new(&s.archive_query)
                    .label("Search SQLite FTS5 context archive")
                    .placeholder(
                        "Search archived transcripts (e.g. circuit breaker, oauth, fusion)...",
                    )
                    .leading_icon(k.glyph.search)
                    .clear_button()
                    .width(None)
                    .on_edit(|st: &mut AppState| &mut st.archive_query)
                    .on_submit(|st: &mut AppState, _tx: &mut Tx| {
                        let q = st.archive_query.text.trim().to_string();
                        st.send_cmd(BackendCommand::SearchArchive(q));
                    })
                    .build(k)
                    .key("archive-search-input"),
            ),
        )
        .child(kumo_primary_button(
            k,
            t,
            "archive-search-btn",
            "Search",
            ButtonSize::Sm,
            |st: &mut AppState| {
                let q = st.archive_query.text.trim().to_string();
                st.send_cmd(BackendCommand::SearchArchive(q.clone()));
                st.push_toast(
                    "Searching FTS5 archive",
                    Some(if q.is_empty() {
                        "Fetching most recent archived sessions.".to_string()
                    } else {
                        format!("BM25 query: \"{q}\"")
                    }),
                    StatusTone::Info,
                );
            },
        ));

    let results = if s.archive_hits.is_empty() {
        empty_state(
            k,
            t,
            "No context archive matches",
            "Enable Context Archive FTS5 in Fusion and run queries to recall past agent reasoning via BM25.",
            None,
        )
    } else {
        let mut hits_col = col().key("archive-hits-list").w_full().gap(8.0);
        for hit in &s.archive_hits {
            hits_col = hits_col.child(archive_hit_card(k, t, hit));
        }
        hits_col
    };

    let body = col().w_full().gap(12.0).child(search_bar).child(results);
    layer_card(t, Some(card_header), body)
}

fn archive_hit_card(k: &Kit, t: &KumoTokens, hit: &ContextArchiveHit) -> El {
    let ts = hit.created_at.format("%Y-%m-%d %H:%M UTC").to_string();
    let snippet_raw = hit.snippet.as_deref().unwrap_or(&hit.content);
    let snippet_clean = strip_snippet_tags(snippet_raw);

    let role_tone = match hit.role.as_str() {
        "assistant" => StatusTone::Brand,
        "user" => StatusTone::Info,
        "system" => StatusTone::Orange,
        _ => StatusTone::Neutral,
    };

    let top = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            row()
                .items_center()
                .gap(6.0)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(provider_icon_el(
                    k,
                    t,
                    &hit.provider_id,
                    &hit.provider_id,
                    18.0,
                ))
                .child(
                    Badge::new(&hit.session_id)
                        .mono()
                        .variant(BadgeVariant::Subtle)
                        .truncate()
                        .build(k),
                )
                .child(
                    text(&hit.model)
                        .font(ty::MONO_SM)
                        .color(t.text_default)
                        .truncate(),
                ),
        )
        .child(
            row()
                .items_center()
                .gap(6.0)
                .child(status_pill(k, t, &hit.role, role_tone))
                .child(
                    Badge::new(format!("BM25 {:.2}", hit.score))
                        .mono()
                        .variant(BadgeVariant::Neutral)
                        .build(k),
                ),
        );

    let mut card = col()
        .key(format!("archive-hit-{}", hit.id))
        .w_full()
        .padding(10.0)
        .gap(6.0)
        .radius(k.radius.md)
        .continuous_corners()
        .fill(t.elevated)
        .border(1.0, t.hairline)
        .child(top);

    if !hit.summary.trim().is_empty() {
        card = card.child(
            text(&hit.summary)
                .font(ty::SECONDARY_SEMIBOLD)
                .color(t.text_strong)
                .wrap()
                .w_full(),
        );
    }

    card.child(
        text(snippet_clean)
            .font(ty::CAPTION)
            .color(t.text_subtle)
            .wrap()
            .w_full(),
    )
    .child(
        text(ts)
            .font(tabular(ty::MONO_SM))
            .color(t.text_placeholder)
            .single_line(),
    )
}

fn mount_create_key_modal(s: &AppState, k: &Kit, t: &KumoTokens, layer: &mut Vec<El>) {
    let modal = &s.create_key_modal;

    let name_field = Field::new()
        .label("Key Name")
        .suffix("Descriptive label shown in audit logs and usage breakdowns.")
        .control(
            TextInput::new(&modal.name_edit)
                .label("API key name")
                .placeholder("e.g. Claude Code Laptop, CI PR Reviewer")
                .autofocus()
                .width(None)
                .on_edit(|st: &mut AppState| &mut st.create_key_modal.name_edit)
                .build(k)
                .key("create-key-name-input"),
        )
        .build(k);

    let limits_row = row()
        .w_full()
        .gap(12.0)
        .child(
            col().grow(1.0).min_w(0.0).child(
                Field::new()
                    .label("RPM Limit")
                    .suffix("Optional requests / min cap")
                    .control(
                        TextInput::new(&modal.rpm_edit)
                            .label("Requests per minute limit")
                            .placeholder("120")
                            .width(None)
                            .on_edit(|st: &mut AppState| &mut st.create_key_modal.rpm_edit)
                            .build(k)
                            .key("create-key-rpm-input"),
                    )
                    .build(k),
            ),
        )
        .child(
            col().grow(1.0).min_w(0.0).child(
                Field::new()
                    .label("Daily Budget (USD)")
                    .suffix("Optional daily spend ceiling")
                    .control(
                        TextInput::new(&modal.budget_edit)
                            .label("Daily budget in USD")
                            .placeholder("25.00")
                            .width(None)
                            .on_edit(|st: &mut AppState| &mut st.create_key_modal.budget_edit)
                            .build(k)
                            .key("create-key-budget-input"),
                    )
                    .build(k),
            ),
        );

    let mut body = col().w_full().gap(14.0).child(name_field).child(limits_row);

    if let Some(secret) = &modal.revealed_secret {
        body = body.child(secret_reveal_banner(
            s,
            k,
            t,
            secret,
            "create-key-modal-secret",
        ));
    }

    let footer = row()
        .items_center()
        .gap(8.0)
        .child(kumo_secondary_button(
            k,
            t,
            "create-key-cancel-btn",
            if modal.revealed_secret.is_some() {
                "Done"
            } else {
                "Cancel"
            },
            ButtonSize::Base,
            |st: &mut AppState, tx: &mut Tx| {
                tx.instant();
                st.create_key_modal.close();
            },
        ))
        .child(kumo_primary_button(
            k,
            t,
            "create-key-submit-btn",
            "Generate API Key",
            ButtonSize::Base,
            |st: &mut AppState| match st.create_key_modal.parse_command() {
                Ok(cmd) => {
                    st.send_cmd(cmd);
                    st.push_toast(
                        "Issuing API key",
                        Some("Saving scoped policy and generating one-time secret.".to_string()),
                        StatusTone::Info,
                    );
                }
                Err(err) => {
                    st.push_toast("Invalid API key parameters", Some(err), StatusTone::Danger);
                }
            },
        ));

    Dialog::new("create-api-key-modal", "Create Gateway API Key")
        .description(
            "Scope requests-per-minute and daily USD caps for a coding agent or CI pipeline.",
        )
        .open(modal.open)
        .width(480.0)
        .fit()
        .body_padded(true)
        .child(body)
        .footer(footer)
        .on_close(|st: &mut AppState| {
            st.create_key_modal.close();
        })
        .build(k, layer);
}

fn secret_reveal_banner(
    s: &AppState,
    k: &Kit,
    t: &KumoTokens,
    secret: &str,
    copy_key: &'static str,
) -> El {
    let copied = s.is_copied(copy_key);
    let secret_cb = secret.to_string();

    col()
        .key(format!("banner-{copy_key}"))
        .w_full()
        .gap(8.0)
        .child(
            Callout::success()
                .title("One-Time API Secret Issued")
                .description("Copy this secret now. Only its SHA-256 hash is persisted — it cannot be retrieved again.")
                .role("status")
                .build(k)
                .key(format!("callout-{copy_key}")),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(8.0)
                .px(10.0)
                .py(8.0)
                .radius(k.radius.md)
                .continuous_corners()
                .fill(t.success_tint)
                .border(1.0, t.success.alpha(0.35))
                .child(
                    text(secret)
                        .font(ty::MONO_MEDIUM)
                        .color(t.success_text)
                        .truncate()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .child(kumo_primary_button(
                    k,
                    t,
                    format!("btn-copy-{copy_key}"),
                    if copied { "Copied Secret" } else { "Copy Secret" },
                    ButtonSize::Sm,
                    move |st: &mut AppState, tx: &mut Tx| {
                        tx.copy(secret_cb.clone());
                        st.mark_copied(copy_key);
                        st.push_toast(
                            "API secret copied",
                            Some("Store securely in your agent environment or secrets manager.".to_string()),
                            StatusTone::Success,
                        );
                    },
                )),
        )
}

fn strip_snippet_tags(raw: &str) -> String {
    raw.replace("<b>", "")
        .replace("</b>", "")
        .replace("<mark>", "")
        .replace("</mark>", "")
}

fn col_header(label: &str, t: &KumoTokens) -> El {
    text(label)
        .font(ty::CAPTION_SEMIBOLD)
        .color(t.text_subtle)
        .single_line()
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

    #[test]
    fn keys_mcp_view_renders_and_opens_create_key_modal_with_secret() {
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
                    let mut root = rune::el().w_full().h_full().child(body);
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

            // Open modal via primary CTA
            rt.click("keys-header-create-btn");
            assert!(rt.state.create_key_modal.open);

            // Simulate backend returning one-time revealed secret
            rt.state.create_key_modal.revealed_secret =
                Some("ur_live_9999_one_time_secret_token".to_string());
            rt.frame(0.1);
            assert!(
                rt.duplicate_keys().is_empty(),
                "duplicate keys with modal open: {:?}",
                rt.duplicate_keys()
            );

            // Close modal via Done button
            rt.click("create-key-cancel-btn");
            assert!(!rt.state.create_key_modal.open);
        }
    }
}
