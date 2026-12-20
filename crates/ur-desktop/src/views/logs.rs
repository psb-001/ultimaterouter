//! Live Request Logs & Split Trace Inspector (`views/logs.rs`).
//!
//! Real-time request stream with search, HTTP status filters, stream pause/resume,
//! tabular metrics, and a 3-tab split Request Inspector (`Overview`, `Payloads`, `Route Trace`).

use rune::{Align, Cursor, El, ScrollSpec, Shadow, Tx, col, el, row, text};
use rune_kit::{
    Badge, BadgeVariant, Callout, CodeView, ControlSize, DescriptionList, Kit, SegmentedControl,
    TextInput,
};
use ur_core::RequestLogEntry;
use ur_storage::RequestLogDetail;

use crate::components::{
    ButtonSize, StatusTone, empty_state, kumo_secondary_button, provider_icon_el, section_header,
    status_pill,
};
use crate::state::{AppState, LogStatusFilter, format_cost_usd, format_tokens_compact};
use crate::theme::{KumoTokens, motion, tabular, ty};

/// Render the Live Request Logs & Split Trace Inspector studio view.
pub fn view(s: &AppState, k: &Kit, t: &KumoTokens, _layer: &mut Vec<El>) -> El {
    let filtered = s.filtered_logs();
    let total_count = s.logs.len();
    let error_count = filtered
        .iter()
        .filter(|entry| entry.status_code == 0 || entry.status_code >= 400)
        .count();

    let active_detail: Option<RequestLogDetail> = s.selected_log_detail.clone().or_else(|| {
        filtered.first().map(|entry| {
            s.log_details
                .get(&entry.id)
                .cloned()
                .unwrap_or_else(|| RequestLogDetail {
                    entry: (*entry).clone(),
                    request_preview: None,
                    response_preview: None,
                })
        })
    });

    let active_id = active_detail.as_ref().map(|d| d.entry.id.as_str());

    let header = section_header(
        k,
        t,
        "Live Request Logs",
        "Inspect live gateway traffic, token usage breakdowns, JSON wire payloads, and failover traces.",
        Some(
            row()
                .items_center()
                .gap(8.0)
                .child(status_pill(
                    k,
                    t,
                    &format!("{} / {} Requests", filtered.len(), total_count),
                    StatusTone::Neutral,
                ))
                .child(status_pill(
                    k,
                    t,
                    if s.logs_paused {
                        "Paused"
                    } else {
                        "Live Stream"
                    },
                    if s.logs_paused {
                        StatusTone::Warning
                    } else {
                        StatusTone::Success
                    },
                )),
        ),
    );

    // ── Toolbar: Search | Status Filter Pills | Pause/Resume ─────────────────
    let mut filter_pills = row()
        .key("logs-status-filters")
        .items_center()
        .gap(4.0)
        .padding(3.0)
        .radius(k.radius.md)
        .continuous_corners()
        .fill(t.recessed)
        .border(1.0, t.hairline);

    for &filter in LogStatusFilter::ALL {
        let active = s.log_status_filter == filter;
        filter_pills = filter_pills.child(
            row()
                .key(format!("log-filter-{}", filter.label()))
                .role("button")
                .focusable(true)
                .h(26.0)
                .px(10.0)
                .center()
                .radius(k.radius.sm)
                .continuous_corners()
                .fill(if active {
                    t.base
                } else {
                    rune::Color::TRANSPARENT
                })
                .hover_fill(if active { t.base } else { t.tint })
                .border(
                    1.0,
                    if active {
                        t.line
                    } else {
                        rune::Color::TRANSPARENT
                    },
                )
                .cursor(Cursor::Pointer)
                .hover_motion(motion::INSTANT, motion::HOVER_EXIT)
                .on_press(move |st: &mut AppState, tx: &mut Tx| {
                    tx.instant();
                    st.log_status_filter = filter;
                })
                .child(
                    text(filter.label())
                        .font(if active {
                            ty::CAPTION_SEMIBOLD
                        } else {
                            ty::CAPTION_MEDIUM
                        })
                        .color(if active { t.text_strong } else { t.text_subtle })
                        .single_line(),
                ),
        );
    }

    let toolbar = row()
        .key("logs-toolbar")
        .w_full()
        .items_center()
        .gap(10.0)
        .child(
            col().grow(1.0).min_w(0.0).child(
                TextInput::new(&s.log_search)
                    .label("Search request logs")
                    .placeholder(
                        "Search by request ID, provider, model, path, scenario, or error...",
                    )
                    .leading_icon(k.glyph.search)
                    .clear_button()
                    .width(None)
                    .on_edit(|st: &mut AppState| &mut st.log_search)
                    .build(k)
                    .key("logs-search-input"),
            ),
        )
        .child(filter_pills)
        .child(kumo_secondary_button(
            k,
            t,
            "logs-pause-toggle-btn",
            if s.logs_paused { "Resume" } else { "Pause" },
            ButtonSize::Sm,
            |st: &mut AppState, tx: &mut Tx| {
                tx.instant();
                st.logs_paused = !st.logs_paused;
            },
        ));

    // ── Split Pane: Left Request Stream (1.25) | Right Inspector (1.0) ───────
    let left_pane = build_logs_table_pane(k, t, &filtered, active_id, error_count);
    let right_pane = build_log_inspector_pane(s, k, t, active_detail.as_ref());

    let split = row()
        .key("logs-split")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .gap(14.0)
        .child(left_pane)
        .child(right_pane);

    col()
        .key("logs-view")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .gap(14.0)
        .child(header)
        .child(toolbar)
        .child(split)
}

fn build_logs_table_pane(
    k: &Kit,
    t: &KumoTokens,
    filtered: &[&RequestLogEntry],
    active_id: Option<&str>,
    error_count: usize,
) -> El {
    let mut header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text("Request Stream")
                .font(ty::CAPTION_SEMIBOLD)
                .color(t.text_subtle),
        );

    if error_count > 0 {
        header = header.child(status_pill(
            k,
            t,
            &format!("{error_count} Errors"),
            StatusTone::Danger,
        ));
    } else {
        header = header.child(
            text(format!("{} visible", filtered.len()))
                .font(tabular(ty::CAPTION_MEDIUM))
                .color(t.text_subtle),
        );
    }

    let table_head = row()
        .key("logs-table-head")
        .w_full()
        .items_center()
        .gap(8.0)
        .px(10.0)
        .pb(8.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.hairline)
        .child(col_header("TIME", t).w(58.0))
        .child(col_header("STATUS", t).w(58.0))
        .child(col_header("PROVIDER / MODEL", t).grow(1.0).min_w(0.0))
        .child(col_header("SCENARIO", t).w(76.0))
        .child(col_header("TOKENS", t).w(60.0).align(Align::End))
        .child(col_header("COST", t).w(60.0).align(Align::End))
        .child(col_header("LATENCY", t).w(62.0).align(Align::End));

    let list_body = if filtered.is_empty() {
        col()
            .key("logs-list-empty")
            .w_full()
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .center()
            .child(empty_state(
                k,
                t,
                "No requests match current filters",
                "Send traffic through the gateway or clear your search/status filter to view live entries.",
                Some(kumo_secondary_button(
                    k,
                    t,
                    "logs-reset-filters-btn",
                    "Reset Filters",
                    ButtonSize::Sm,
                    |st: &mut AppState, tx: &mut Tx| {
                        tx.instant();
                        st.log_search.clear();
                        st.log_status_filter = LogStatusFilter::All;
                    },
                )),
            ))
    } else {
        let mut rows = col()
            .key("logs-list-scroll")
            .w_full()
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .gap(3.0)
            .pt(4.0);

        for entry in filtered {
            let selected = active_id == Some(entry.id.as_str());
            rows = rows.child(log_table_row(k, t, entry, selected));
        }
        rows
    };

    let body = col()
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .child(table_head)
        .child(list_body);

    fill_layer_card(t, "logs-table-card", 1.25, Some(header), body)
}

fn log_table_row(k: &Kit, t: &KumoTokens, entry: &RequestLogEntry, selected: bool) -> El {
    let entry_id = entry.id.clone();
    let time_str = entry.timestamp.format("%H:%M:%S").to_string();
    let status_tone = http_status_tone(entry.status_code);
    let status_str = if entry.status_code == 0 {
        "ERR".to_string()
    } else {
        entry.status_code.to_string()
    };
    let scenario_str = entry.scenario.as_deref().unwrap_or("direct");

    let bg = if selected {
        t.brand_tint
    } else {
        rune::Color::TRANSPARENT
    };
    let border = if selected {
        t.brand
    } else {
        rune::Color::TRANSPARENT
    };

    row()
        .key(format!("log-row-{}", entry.id))
        .role("button")
        .focusable(true)
        .w_full()
        .items_center()
        .gap(8.0)
        .px(10.0)
        .py(8.0)
        .radius(k.radius.sm)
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
            st.select_log(entry_id.clone());
        })
        .child(
            text(time_str)
                .font(tabular(ty::MONO_SM))
                .color(t.text_subtle)
                .w(58.0)
                .single_line(),
        )
        .child(
            row()
                .w(58.0)
                .items_center()
                .child(status_pill(k, t, &status_str, status_tone)),
        )
        .child(
            row()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .child(provider_icon_el(
                    k,
                    t,
                    &entry.provider_id,
                    &entry.provider_id,
                    22.0,
                ))
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(1.0)
                        .child(
                            text(&entry.resolved_model)
                                .font(ty::CAPTION_MEDIUM)
                                .color(if selected {
                                    t.brand_text
                                } else {
                                    t.text_strong
                                })
                                .truncate(),
                        )
                        .child(
                            text(&entry.provider_id)
                                .font(ty::MONO_SM)
                                .color(t.text_subtle)
                                .truncate(),
                        ),
                ),
        )
        .child(
            row().w(76.0).items_center().child(
                Badge::new(scenario_str)
                    .variant(BadgeVariant::Subtle)
                    .truncate()
                    .build(k),
            ),
        )
        .child(
            text(format_tokens_compact(entry.usage.total_tokens))
                .font(tabular(ty::MONO_SM))
                .color(t.text_default)
                .w(60.0)
                .align(Align::End)
                .single_line(),
        )
        .child(
            text(format_cost_usd(entry.cost_usd))
                .font(tabular(ty::MONO_SM))
                .color(t.text_default)
                .w(60.0)
                .align(Align::End)
                .single_line(),
        )
        .child(
            text(format!("{} ms", entry.latency_ms))
                .font(tabular(ty::MONO_SM))
                .color(t.text_subtle)
                .w(62.0)
                .align(Align::End)
                .single_line(),
        )
}

fn build_log_inspector_pane(
    s: &AppState,
    k: &Kit,
    t: &KumoTokens,
    detail: Option<&RequestLogDetail>,
) -> El {
    let active_tab = s.log_inspector_tab.min(2);

    let tabs = SegmentedControl::new(&["Overview", "Payloads", "Route Trace"], Some(active_tab))
        .key("logs-inspector-tabs")
        .label("Inspector sections")
        .as_tabs()
        .fit()
        .on_pick(|st: &mut AppState, idx: usize, tx: &mut Tx| {
            tx.instant();
            st.log_inspector_tab = idx;
        })
        .build(k);

    let header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text("Request Inspector")
                .font(ty::CAPTION_SEMIBOLD)
                .color(t.text_subtle)
                .single_line(),
        )
        .child(tabs);

    let Some(detail) = detail else {
        return fill_layer_card(
            t,
            "logs-inspector-card",
            1.0,
            Some(header),
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .center()
                .child(empty_state(
                    k,
                    t,
                    "No request selected",
                    "Click any request row on the left to inspect wire payloads, tokens, and failover attempts.",
                    None,
                )),
        );
    };

    let tab_content = match active_tab {
        0 => inspector_overview_tab(k, t, detail),
        1 => inspector_payloads_tab(s, k, t, detail),
        _ => inspector_trace_tab(k, t, detail),
    };

    let scroll = col()
        .key(format!(
            "logs-inspector-scroll-{}-{active_tab}",
            detail.entry.id
        ))
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .gap(14.0)
        .child(tab_content);

    fill_layer_card(t, "logs-inspector-card", 1.0, Some(header), scroll)
}

fn inspector_overview_tab(k: &Kit, t: &KumoTokens, detail: &RequestLogDetail) -> El {
    let entry = &detail.entry;
    let status_tone = http_status_tone(entry.status_code);
    let status_label = format!("HTTP {}", entry.status_code);

    let mut summary = col().w_full().gap(12.0);

    // Top banner strip
    let mut top_bar = row()
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .child(status_pill(k, t, &status_label, status_tone))
        .child(
            Badge::new(format!("{} {}", entry.method, entry.path))
                .mono()
                .variant(BadgeVariant::Neutral)
                .build(k),
        )
        .child(
            Badge::new(format!("{} ms", entry.latency_ms))
                .mono()
                .variant(BadgeVariant::Subtle)
                .build(k),
        )
        .child(
            Badge::new(format_cost_usd(entry.cost_usd))
                .mono()
                .variant(BadgeVariant::Subtle)
                .build(k),
        );

    if let Some(ttft) = entry.ttft_ms {
        top_bar = top_bar.child(
            Badge::new(format!("TTFT {ttft} ms"))
                .mono()
                .variant(BadgeVariant::Subtle)
                .build(k),
        );
    }
    summary = summary.child(top_bar);

    // Error banner if present
    if let Some(err) = &entry.error {
        summary = summary.child(
            Callout::danger()
                .title("Upstream Error")
                .description(err.clone())
                .role("alert")
                .build(k)
                .key(format!("log-err-banner-{}", entry.id)),
        );
    }

    // Metadata description list
    let provider_account = match &entry.account_id {
        Some(acct) => format!("{} ({acct})", entry.provider_id),
        None => entry.provider_id.clone(),
    };
    let wire_flow = format!(
        "{} -> {}",
        entry.ingress_format.as_str(),
        entry.egress_format.as_str()
    );
    let scenario_combo = match (
        entry.scenario.as_deref(),
        entry.combo_id.as_deref(),
        entry.rule_id.as_deref(),
    ) {
        (Some(sc), Some(cb), _) => format!("{sc} · combo:{cb}"),
        (Some(sc), None, Some(r)) => format!("{sc} · rule:{r}"),
        (Some(sc), None, None) => sc.to_string(),
        (None, Some(cb), _) => format!("combo:{cb}"),
        (None, None, Some(r)) => format!("rule:{r}"),
        (None, None, None) => "direct".to_string(),
    };

    let meta = DescriptionList::new()
        .key(format!("log-meta-{}", entry.id))
        .label("Request metadata")
        .control_size(ControlSize::Small)
        .label_width(116.0)
        .item_mono("Request ID", &entry.id)
        .item_mono(
            "Timestamp",
            entry.timestamp.format("%Y-%m-%d %H:%M:%S UTC").to_string(),
        )
        .item_mono("Wire Format", wire_flow)
        .item_mono("Provider / Acct", provider_account)
        .item_mono("Requested Model", &entry.requested_model)
        .item_mono("Resolved Model", &entry.resolved_model)
        .item_mono("Scenario / Route", scenario_combo)
        .item_mono("Cost USD", format_cost_usd(entry.cost_usd))
        .build(k);

    summary = summary.child(
        col()
            .w_full()
            .padding(12.0)
            .radius(k.radius.md)
            .continuous_corners()
            .fill(t.elevated)
            .border(1.0, t.hairline)
            .child(meta),
    );

    // Token breakdown tiles
    let u = &entry.usage;
    let tokens_row_1 = row()
        .w_full()
        .gap(8.0)
        .child(token_stat_tile(k, t, "Input", u.input_tokens, t.chart[0]))
        .child(token_stat_tile(k, t, "Output", u.output_tokens, t.chart[1]))
        .child(token_stat_tile(k, t, "Total", u.total_tokens, t.brand));

    let tokens_row_2 = row()
        .w_full()
        .gap(8.0)
        .child(token_stat_tile(
            k,
            t,
            "Cache Read",
            u.cache_read_tokens,
            t.success,
        ))
        .child(token_stat_tile(
            k,
            t,
            "Cache Write",
            u.cache_write_tokens,
            t.chart[4],
        ))
        .child(token_stat_tile(
            k,
            t,
            "Reasoning",
            u.reasoning_tokens,
            t.chart[3],
        ));

    let mut token_section = col()
        .w_full()
        .gap(8.0)
        .child(
            text("Token Accounting")
                .font(ty::CAPTION_SEMIBOLD)
                .color(t.text_default),
        )
        .child(tokens_row_1)
        .child(tokens_row_2);

    if let Some(trace) = &entry.trace
        && trace.token_saver_applied
        && trace.tokens_saved > 0
    {
        token_section = token_section.child(status_pill(
            k,
            t,
            &format!(
                "Token Saver trimmed {} input tokens",
                format_tokens_compact(trace.tokens_saved)
            ),
            StatusTone::Success,
        ));
    }

    summary.child(token_section)
}

fn inspector_payloads_tab(s: &AppState, k: &Kit, t: &KumoTokens, detail: &RequestLogDetail) -> El {
    let entry_id = &detail.entry.id;

    let req_block = payload_code_section(
        s,
        k,
        t,
        "Inbound Request Preview",
        format!("log-req-copy-{entry_id}"),
        format!("log-req-code-{entry_id}"),
        detail.request_preview.as_deref(),
        "No inbound request payload captured for this log entry.",
    );

    let resp_block = payload_code_section(
        s,
        k,
        t,
        "Outbound Response Preview",
        format!("log-resp-copy-{entry_id}"),
        format!("log-resp-code-{entry_id}"),
        detail.response_preview.as_deref(),
        "No outbound response payload captured for this log entry.",
    );

    col().w_full().gap(14.0).child(req_block).child(resp_block)
}

#[allow(clippy::too_many_arguments)]
fn payload_code_section(
    s: &AppState,
    k: &Kit,
    t: &KumoTokens,
    title: &str,
    copy_key: String,
    code_key: String,
    raw: Option<&str>,
    empty_msg: &str,
) -> El {
    let pretty = raw.map(pretty_json_or_raw);
    let copied = s.is_copied(&copy_key);

    let mut header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            row()
                .items_center()
                .gap(6.0)
                .child(text(title).font(ty::CAPTION_SEMIBOLD).color(t.text_default))
                .child(
                    Badge::new("JSON")
                        .mono()
                        .variant(BadgeVariant::Subtle)
                        .build(k),
                ),
        );

    if let Some(payload) = pretty.clone() {
        let copy_key_cb = copy_key.clone();
        header = header.child(kumo_secondary_button(
            k,
            t,
            format!("btn-{copy_key}"),
            if copied { "Copied" } else { "Copy JSON" },
            ButtonSize::Sm,
            move |st: &mut AppState, tx: &mut Tx| {
                tx.copy(payload.clone());
                st.mark_copied(copy_key_cb.clone());
            },
        ));
    }

    let body = if let Some(formatted) = pretty {
        CodeView::new(&formatted)
            .key(code_key)
            .label(title)
            .language("json")
            .line_numbers(true)
            .wrap(true)
            .max_height(230.0)
            .scroll_bar(true)
            .style(ty::MONO_SM)
            .build(k)
    } else {
        row()
            .w_full()
            .padding(14.0)
            .radius(k.radius.md)
            .continuous_corners()
            .fill(t.elevated)
            .border(1.0, t.hairline)
            .child(
                text(empty_msg)
                    .font(ty::CAPTION)
                    .color(t.text_subtle)
                    .wrap()
                    .w_full(),
            )
    };

    col().w_full().gap(6.0).child(header).child(body)
}

fn inspector_trace_tab(k: &Kit, t: &KumoTokens, detail: &RequestLogDetail) -> El {
    let Some(trace) = &detail.entry.trace else {
        return empty_state(
            k,
            t,
            "No route trace recorded",
            "This entry did not capture step-by-step routing attempts.",
            None,
        );
    };

    let mut pills = row().w_full().flex_wrap().items_center().gap(6.0);
    if let Some(sc) = &trace.matched_scenario {
        pills = pills.child(status_pill(
            k,
            t,
            &format!("Scenario: {sc}"),
            StatusTone::Brand,
        ));
    }
    if let Some(rule_name) = &trace.matched_rule_name {
        pills = pills.child(status_pill(
            k,
            t,
            &format!("Rule: {rule_name}"),
            StatusTone::Info,
        ));
    }
    if let Some(strategy) = trace.combo_strategy {
        pills = pills.child(status_pill(
            k,
            t,
            &format!("Combo: {}", strategy.as_str()),
            StatusTone::Orange,
        ));
    }
    if let Some(thinking) = trace.thinking_level {
        pills = pills.child(
            Badge::new(format!("thinking:{thinking}"))
                .mono()
                .variant(BadgeVariant::Accent)
                .build(k),
        );
    }

    let mut list = col().w_full().gap(8.0);
    if trace.attempts.is_empty() {
        list = list.child(
            row()
                .w_full()
                .padding(12.0)
                .radius(k.radius.md)
                .fill(t.elevated)
                .border(1.0, t.hairline)
                .child(
                    text("No upstream dispatch attempts recorded.")
                        .font(ty::CAPTION)
                        .color(t.text_subtle),
                ),
        );
    } else {
        for (idx, attempt) in trace.attempts.iter().enumerate() {
            let step_tone = if attempt.succeeded {
                StatusTone::Success
            } else {
                StatusTone::Danger
            };
            let code_text = attempt
                .status_code
                .map(|c| format!("HTTP {c}"))
                .unwrap_or_else(|| "ERR".to_string());

            let mut card = col()
                .key(format!("trace-attempt-{}-{idx}", detail.entry.id))
                .w_full()
                .padding(12.0)
                .gap(8.0)
                .radius(k.radius.md)
                .continuous_corners()
                .fill(t.elevated)
                .border(
                    1.0,
                    if attempt.succeeded {
                        t.success.alpha(0.32)
                    } else {
                        t.danger.alpha(0.35)
                    },
                )
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .child(
                            row()
                                .items_center()
                                .gap(8.0)
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0)
                                .child(
                                    Badge::new(format!("#{}", idx + 1))
                                        .mono()
                                        .variant(BadgeVariant::Neutral)
                                        .build(k),
                                )
                                .child(provider_icon_el(
                                    k,
                                    t,
                                    &attempt.provider_id,
                                    &attempt.provider_id,
                                    22.0,
                                ))
                                .child(
                                    col()
                                        .grow(1.0)
                                        .shrink()
                                        .min_w(0.0)
                                        .gap(1.0)
                                        .child(
                                            text(format!(
                                                "{} / {}",
                                                attempt.provider_id, attempt.model
                                            ))
                                            .font(ty::MONO_MEDIUM)
                                            .color(t.text_strong)
                                            .truncate(),
                                        )
                                        .child(
                                            text(
                                                attempt
                                                    .account_id
                                                    .as_deref()
                                                    .unwrap_or("default pool"),
                                            )
                                            .font(ty::CAPTION)
                                            .color(t.text_subtle)
                                            .truncate(),
                                        ),
                                ),
                        )
                        .child(
                            row()
                                .items_center()
                                .gap(6.0)
                                .child(status_pill(k, t, &code_text, step_tone))
                                .child(
                                    text(format!("{} ms", attempt.latency_ms))
                                        .font(tabular(ty::MONO_SM))
                                        .color(t.text_subtle)
                                        .single_line(),
                                ),
                        ),
                );

            if let Some(err) = &attempt.error {
                card = card.child(
                    row()
                        .w_full()
                        .px(10.0)
                        .py(7.0)
                        .radius(k.radius.sm)
                        .fill(t.danger_tint)
                        .border(1.0, t.danger.alpha(0.25))
                        .child(
                            text(err)
                                .font(ty::CAPTION)
                                .color(t.danger_text)
                                .wrap()
                                .w_full(),
                        ),
                );
            }

            list = list.child(card);
        }
    }

    col()
        .w_full()
        .gap(12.0)
        .child(pills)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .child(
                    text("Routing & Failover Attempts")
                        .font(ty::CAPTION_SEMIBOLD)
                        .color(t.text_default),
                )
                .child(
                    text(format!("{} attempt(s)", trace.attempts.len()))
                        .font(tabular(ty::CAPTION_MEDIUM))
                        .color(t.text_subtle),
                ),
        )
        .child(list)
}

fn token_stat_tile(k: &Kit, t: &KumoTokens, label: &str, tokens: u64, accent: rune::Color) -> El {
    col()
        .grow(1.0)
        .min_w(0.0)
        .padding(10.0)
        .gap(4.0)
        .radius(k.radius.md)
        .continuous_corners()
        .fill(t.elevated)
        .border(1.0, t.hairline)
        .child(
            row()
                .items_center()
                .gap(5.0)
                .child(el().size(5.0, 5.0).radius(999.0).fill(accent))
                .child(
                    text(label)
                        .font(ty::CAPTION)
                        .color(t.text_subtle)
                        .truncate(),
                ),
        )
        .child(
            text(format_tokens_compact(tokens))
                .font(tabular(ty::SECONDARY_SEMIBOLD))
                .color(t.text_strong)
                .single_line(),
        )
}

fn col_header(label: &str, t: &KumoTokens) -> El {
    text(label)
        .font(ty::CAPTION_SEMIBOLD)
        .color(t.text_placeholder)
        .single_line()
}

fn http_status_tone(code: u16) -> StatusTone {
    if (200..400).contains(&code) {
        StatusTone::Success
    } else if (400..500).contains(&code) {
        StatusTone::Warning
    } else {
        StatusTone::Danger
    }
}

fn pretty_json_or_raw(raw: &str) -> String {
    serde_json::from_str::<serde_json::Value>(raw)
        .and_then(|v| serde_json::to_string_pretty(&v))
        .unwrap_or_else(|_| raw.to_string())
}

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
    use rune::{Cx, Env, Runtime};

    #[test]
    fn logs_view_renders_filters_and_inspector_tabs_cleanly() {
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

            rt.click("logs-pause-toggle-btn");
            assert!(rt.state.logs_paused);

            rt.click("log-filter-Errors");
            assert_eq!(rt.state.log_status_filter, LogStatusFilter::Error);
            rt.frame(0.1);
            assert!(rt.duplicate_keys().is_empty());

            // Exercise all 3 inspector tabs (Overview, Payloads, Route Trace)
            rt.state.log_inspector_tab = 1;
            rt.frame(0.2);
            assert!(rt.duplicate_keys().is_empty());

            rt.state.log_inspector_tab = 2;
            rt.frame(0.3);
            assert!(rt.duplicate_keys().is_empty());
        }
    }
}
