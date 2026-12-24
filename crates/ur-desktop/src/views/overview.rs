//! Overview Dashboard view (`NavPage::Overview`) for Ultimate Router (`ur-desktop`).
//!
//! Renders the live gateway control center in Cloudflare Kumo + Emil Kowalski craft:
//! - Page header with live `req/s` & `tok/s` telemetry pill, gateway status badge, live toggle
//!   `Switch`, and one-click Refresh trigger
//! - 4-column tabular KPI row (Total Requests, Tokens Routed, Estimated Cost, Avg Latency)
//! - 2-column Kumo chart row (`rune_kit::LineChart` for 24h throughput & latency trend,
//!   `rune_kit::BarChart` for spend/requests by provider)
//! - 2-column operations row (Active CCR Scenario Routes + Quick Connect copyable URLs,
//!   Provider Circuit Health with one-click circuit breaker reset)
//! - Recent Live Requests preview table where clicking any row jumps directly to `NavPage::Logs`
//!   with that request selected in the inspector

use std::time::Duration;

use rune::{Cursor, El, ScrollSpec, Tx, WakeKey, col, el, icon, row, text};
use rune_kit::{BarChart, Kit, LineChart, ScrollBar, Switch};
use ur_core::{CircuitState, ProviderHealthSnapshot, RequestLogEntry};
use ur_providers::configured_model_providers;

use crate::components::{
    ButtonSize, StatusTone, empty_state, kpi_card, kumo_ghost_button, kumo_primary_button,
    kumo_secondary_button, layer_card, provider_icon_el, section_header, status_pill,
};
use crate::state::{
    AppState, BackendCommand, NavPage, ProviderFilterCategory, format_cost_usd,
    format_tokens_compact,
};
use crate::theme::{KumoTokens, motion, tabular, ty};

/// Keyed wake token used to clear `"Copied"` confirmation feedback after 2 seconds.
const COPY_RESET_WAKE: WakeKey = WakeKey::new(0x0055_5201);

/// Render the Overview Dashboard view.
pub fn view(s: &AppState, k: &Kit, t: &KumoTokens, _layer: &mut Vec<El>) -> El {
    let mut content = col()
        .key("overview-content")
        .w_full()
        .gap(20.0)
        .px(24.0)
        .py(22.0)
        .child(build_header(s, k, t));

    if s.logs.is_empty() && s.usage.total_requests == 0 {
        let connected = !configured_model_providers(&s.config.providers, |_| None).is_empty();
        let (hint, action) = if connected {
            (
                "Choose an agent and the model it should use.",
                "Set up an agent",
            )
        } else {
            (
                "Connect a provider to use its models in your coding agent.",
                "Add provider",
            )
        };
        content = content.child(layer_card(
            t,
            None,
            col()
                .key("overview-get-started")
                .w_full()
                .gap(12.0)
                .padding(10.0)
                .child(
                    text("Connect a coding agent")
                        .font(ty::H3)
                        .color(t.text_strong),
                )
                .child(text(hint).font(ty::SECONDARY).color(t.text_subtle).wrap())
                .child(row().child(kumo_primary_button(
                    k,
                    t,
                    "overview-start-setup",
                    action,
                    ButtonSize::Base,
                    move |st: &mut AppState| {
                        st.page = if connected {
                            NavPage::Agents
                        } else {
                            NavPage::Providers
                        };
                        if !connected {
                            st.provider_category = ProviderFilterCategory::All;
                            st.provider_search.clear();
                        }
                    },
                ))),
        ));
    } else {
        content = content
            .child(build_kpi_row(s, k, t))
            .child(build_charts_row(s, k, t))
            .child(build_operations_row(s, k, t))
            .child(build_recent_requests_card(s, k, t));
    }

    col()
        .key("view-overview")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(
            col()
                .key("overview-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(content)
                .scroll_bar(k),
        )
}

// ── 1. Header & Gateway Controls ───────────────────────────────────────────────

fn build_header(s: &AppState, k: &Kit, t: &KumoTokens) -> El {
    let gateway_label = if s.gateway_running {
        format!("Online :{}", s.gateway_port)
    } else {
        "Offline".to_string()
    };
    let gateway_tone = if s.gateway_running {
        StatusTone::Success
    } else {
        StatusTone::Danger
    };

    // Live throughput readout pill driven by zero-relayout `LiveText` counters.
    let live_pill = row()
        .key("overview-live-throughput")
        .items_center()
        .gap(8.0)
        .h(28.0)
        .px(10.0)
        .radius(999.0)
        .fill(t.base)
        .border(1.0, t.hairline)
        .child(
            el().size(6.0, 6.0)
                .radius(999.0)
                .fill(if s.gateway_running {
                    t.brand
                } else {
                    t.text_inactive
                }),
        )
        .child(
            text(s.live_rps.get().as_ref())
                .font(tabular(ty::CAPTION_MEDIUM))
                .color(t.text_default)
                .single_line()
                .live_text(&s.live_rps),
        )
        .child(el().size(3.0, 3.0).radius(999.0).fill(t.interact))
        .child(
            text(s.live_tps.get().as_ref())
                .font(tabular(ty::CAPTION_MEDIUM))
                .color(t.text_subtle)
                .single_line()
                .live_text(&s.live_tps),
        );

    let gateway_toggle = row()
        .key("overview-gateway-toggle-wrap")
        .items_center()
        .gap(8.0)
        .h(34.0)
        .px(10.0)
        .radius(k.radius.md)
        .continuous_corners()
        .fill(t.base)
        .border(1.0, t.line)
        .child(status_pill(k, t, &gateway_label, gateway_tone))
        .child(
            Switch::new(s.gateway_running)
                .key("overview-gateway-switch")
                .label("Toggle Gateway")
                .hide_label()
                .flat()
                .track_on_color(t.brand)
                .on_toggle(|st: &mut AppState| {
                    let target = !st.gateway_running;
                    st.gateway_running = target;
                    st.status.running = target;
                    st.send_cmd(BackendCommand::ToggleGateway(target));
                    st.push_toast(
                        if target {
                            "Starting gateway"
                        } else {
                            "Stopping gateway"
                        },
                        Some(st.gateway_base_url()),
                        if target {
                            StatusTone::Info
                        } else {
                            StatusTone::Warning
                        },
                    );
                })
                .build(k)
                .min_h(24.0),
        );

    let refresh_btn = kumo_secondary_button(
        k,
        t,
        "overview-refresh-btn",
        "Refresh",
        ButtonSize::Base,
        |st: &mut AppState| {
            st.send_cmd(BackendCommand::RefreshAll);
            st.push_toast(
                "Telemetry refreshed",
                Some("Synced health, usage, and request logs".to_string()),
                StatusTone::Neutral,
            );
        },
    );

    let trailing = row()
        .key("overview-header-actions")
        .items_center()
        .gap(10.0)
        .child(live_pill)
        .child(gateway_toggle)
        .child(refresh_btn);

    section_header(k, t, NavPage::Overview.title(), "", Some(trailing))
}

// ── 2. 4-Column KPI Row ────────────────────────────────────────────────────────

fn build_kpi_row(s: &AppState, k: &Kit, t: &KumoTokens) -> El {
    let total_reqs = s.usage.total_requests;
    let success_rate = if total_reqs > 0 {
        (s.usage.successful_requests as f64 / total_reqs as f64) * 100.0
    } else {
        100.0
    };
    let success_badge = if total_reqs > 0 {
        format!("{success_rate:.1}% OK")
    } else {
        "No traffic".to_string()
    };
    let success_tone = if total_reqs == 0 {
        StatusTone::Neutral
    } else if success_rate >= 99.0 {
        StatusTone::Success
    } else if success_rate >= 95.0 {
        StatusTone::Warning
    } else {
        StatusTone::Danger
    };

    let cache_pct = if s.usage.total_input_tokens > 0 {
        ((s.usage.total_cache_read_tokens as f64 / s.usage.total_input_tokens as f64) * 100.0)
            .clamp(0.0, 100.0)
    } else {
        0.0
    };
    let cache_badge = if s.usage.total_cache_read_tokens > 0 {
        format!("{cache_pct:.0}% cached")
    } else {
        "24h window".to_string()
    };

    let model_count = s.usage.by_model.len();
    let cost_badge = if model_count > 0 {
        format!(
            "{model_count} {}",
            if model_count == 1 { "model" } else { "models" }
        )
    } else {
        "24h est.".to_string()
    };

    let avg_latency_display = if s.usage.avg_latency_ms > 0.0 {
        format!("{:.0} ms", s.usage.avg_latency_ms)
    } else {
        "—".to_string()
    };
    let active_badge = if s.status.active_requests > 0 {
        format!("{} active", s.status.active_requests)
    } else if s.gateway_running {
        "Idle".to_string()
    } else {
        "Stopped".to_string()
    };
    let active_tone = if s.status.active_requests > 0 {
        StatusTone::Brand
    } else {
        StatusTone::Neutral
    };

    row()
        .key("overview-kpi-row")
        .w_full()
        .gap(12.0)
        .child(
            col()
                .key("kpi-requests")
                .grow(1.0)
                .min_w(0.0)
                .child(kpi_card(
                    k,
                    t,
                    "Total Requests",
                    format_u64_commas(total_reqs),
                    Some((&success_badge, success_tone)),
                    t.brand,
                )),
        )
        .child(col().key("kpi-tokens").grow(1.0).min_w(0.0).child(kpi_card(
            k,
            t,
            "Tokens Routed",
            format_tokens_compact(s.usage.total_tokens),
            Some((
                &cache_badge,
                if s.usage.total_cache_read_tokens > 0 {
                    StatusTone::Info
                } else {
                    StatusTone::Neutral
                },
            )),
            t.chart[4],
        )))
        .child(col().key("kpi-cost").grow(1.0).min_w(0.0).child(kpi_card(
            k,
            t,
            "Estimated Cost",
            format_cost_usd(s.usage.total_cost_usd),
            Some((&cost_badge, StatusTone::Neutral)),
            t.chart[1],
        )))
        .child(
            col()
                .key("kpi-latency")
                .grow(1.0)
                .min_w(0.0)
                .child(kpi_card(
                    k,
                    t,
                    "Avg Latency",
                    avg_latency_display,
                    Some((&active_badge, active_tone)),
                    t.chart[3],
                )),
        )
}

// ── 3. 2-Column Charts Row ─────────────────────────────────────────────────────

fn build_charts_row(s: &AppState, k: &Kit, t: &KumoTokens) -> El {
    let throughput_card = build_throughput_chart_card(s, k, t);
    let provider_card = build_provider_spend_card(s, k, t);

    row()
        .key("overview-charts-row")
        .w_full()
        .gap(16.0)
        .items_start()
        .child(
            col()
                .key("overview-chart-left")
                .grow(1.4)
                .min_w(0.0)
                .child(throughput_card),
        )
        .child(
            col()
                .key("overview-chart-right")
                .grow(1.0)
                .min_w(0.0)
                .child(provider_card),
        )
}

fn build_throughput_chart_card(s: &AppState, k: &Kit, t: &KumoTokens) -> El {
    let header = col().w_full().gap(6.0).child(
        text("24h Throughput & Latency")
            .font(ty::SECONDARY_SEMIBOLD)
            .color(t.text_strong)
            .truncate(),
    );

    let body = if s.timeseries.is_empty() {
        empty_state(
            k,
            t,
            "No hourly telemetry yet",
            "Send requests through the gateway to populate 24-hour throughput and latency curves.",
            None,
        )
    } else {
        let labels: Vec<String> = s.timeseries.iter().map(|pt| pt.label.clone()).collect();
        let req_values: Vec<f32> = s.timeseries.iter().map(|pt| pt.requests as f32).collect();
        let latency_values: Vec<f32> = s
            .timeseries
            .iter()
            .map(|pt| pt.avg_latency_ms as f32)
            .collect();

        let peak_req = s.timeseries.iter().map(|pt| pt.requests).max().unwrap_or(0);
        let total_errors: u64 = s.timeseries.iter().map(|pt| pt.errors).sum();
        let avg_lat = if s.timeseries.is_empty() {
            0.0
        } else {
            s.timeseries.iter().map(|pt| pt.avg_latency_ms).sum::<f64>() / s.timeseries.len() as f64
        };

        let chart = LineChart::new("overview-line-throughput")
            .label("24h request throughput and average latency")
            .labels(labels)
            .series_colored("Requests", req_values, t.chart[0])
            .series_colored("Latency (ms)", latency_values, t.chart[4])
            .height(192.0)
            .line_width(2.0)
            .max_x_labels(8)
            .format(|v| format!("{v:.0}"))
            .build(k);

        let footer_stats = row()
            .w_full()
            .pt(10.0)
            .border_sides([1.0, 0.0, 0.0, 0.0], t.hairline)
            .gap(10.0)
            .items_center()
            .child(mini_stat(
                t,
                "Peak / hr",
                format!("{} req", format_u64_commas(peak_req)),
            ))
            .child(mini_stat(t, "Mean Latency", format!("{avg_lat:.0} ms")))
            .child(mini_stat(t, "24h Errors", format_u64_commas(total_errors)))
            .child(mini_stat(t, "Uptime", format_uptime(s.status.uptime_secs)));

        col().w_full().gap(12.0).child(chart).child(footer_stats)
    };

    layer_card(t, Some(header), body)
}

fn build_provider_spend_card(s: &AppState, k: &Kit, t: &KumoTokens) -> El {
    let mut ranked: Vec<_> = s.usage.by_provider.values().collect();
    let has_cost = ranked.iter().any(|p| p.cost_usd > 0.0001);
    ranked.sort_by(|a, b| {
        if has_cost {
            b.cost_usd
                .partial_cmp(&a.cost_usd)
                .unwrap_or(std::cmp::Ordering::Equal)
        } else {
            b.requests.cmp(&a.requests)
        }
    });

    let metric_label = if has_cost {
        "Cost by Provider"
    } else {
        "Requests by Provider"
    };
    let trailing_metric = if has_cost {
        format_cost_usd(s.usage.total_cost_usd)
    } else {
        format!("{} req", format_u64_commas(s.usage.total_requests))
    };

    let header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text(metric_label)
                .font(ty::SECONDARY_SEMIBOLD)
                .color(t.text_strong)
                .single_line(),
        )
        .child(
            text(trailing_metric)
                .font(tabular(ty::CAPTION_MEDIUM))
                .color(t.text_subtle)
                .single_line(),
        );

    let body = if ranked.is_empty() {
        empty_state(
            k,
            t,
            "No provider breakdown",
            "Provider spend and request distribution will appear once requests complete.",
            None,
        )
    } else {
        let top_six: Vec<_> = ranked.iter().copied().take(6).collect();
        let bar_entries: Vec<(String, f32)> = top_six
            .iter()
            .map(|p| {
                let val = if has_cost {
                    p.cost_usd as f32
                } else {
                    p.requests as f32
                };
                (p.provider_id.clone(), val)
            })
            .collect();

        let bar_chart = if has_cost {
            BarChart::new("overview-bar-providers")
                .label("Estimated spend by provider")
                .bars(bar_entries)
                .horizontal()
                .color(t.chart[0])
                .format(|v| format_cost_usd(f64::from(v)))
                .build(k)
        } else {
            BarChart::new("overview-bar-providers")
                .label("Requests by provider")
                .bars(bar_entries)
                .horizontal()
                .color(t.chart[0])
                .format(|v| format!("{v:.0}"))
                .build(k)
        };

        let mut breakdown_rows = col()
            .w_full()
            .gap(6.0)
            .pt(10.0)
            .border_sides([1.0, 0.0, 0.0, 0.0], t.hairline);

        for (idx, p) in top_six.iter().take(4).enumerate() {
            let swatch = t.chart[idx % t.chart.len()];
            breakdown_rows = breakdown_rows.child(
                row()
                    .key(format!("overview-provider-legend-{}", p.provider_id))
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
                            .child(el().size(7.0, 7.0).radius(2.0).fill(swatch))
                            .child(provider_icon_el(k, t, &p.provider_id, &p.provider_id, 20.0))
                            .child(
                                text(&p.provider_id)
                                    .font(ty::CAPTION_MEDIUM)
                                    .color(t.text_default)
                                    .truncate(),
                            ),
                    )
                    .child(
                        row()
                            .items_center()
                            .gap(10.0)
                            .child(
                                text(format!("{} req", format_u64_commas(p.requests)))
                                    .font(tabular(ty::CAPTION))
                                    .color(t.text_subtle)
                                    .single_line(),
                            )
                            .child(
                                text(format_cost_usd(p.cost_usd))
                                    .font(tabular(ty::CAPTION_MEDIUM))
                                    .color(t.text_strong)
                                    .single_line(),
                            ),
                    ),
            );
        }

        col()
            .w_full()
            .gap(12.0)
            .child(bar_chart)
            .child(breakdown_rows)
    };

    layer_card(t, Some(header), body)
}

// ── 4. 2-Column Operations Row ─────────────────────────────────────────────────

fn build_operations_row(s: &AppState, k: &Kit, t: &KumoTokens) -> El {
    let scenarios_card = build_scenarios_quick_connect_card(s, k, t);
    let health_card = build_circuit_health_card(s, k, t);

    row()
        .key("overview-ops-row")
        .w_full()
        .gap(16.0)
        .items_start()
        .child(
            col()
                .key("overview-ops-left")
                .grow(1.15)
                .min_w(0.0)
                .child(scenarios_card),
        )
        .child(
            col()
                .key("overview-ops-right")
                .grow(1.0)
                .min_w(0.0)
                .child(health_card),
        )
}

fn build_scenarios_quick_connect_card(s: &AppState, k: &Kit, t: &KumoTokens) -> El {
    let sc = &s.config.scenarios;
    let long_ctx_note = format!(">{} tok", format_tokens_compact(sc.long_context_threshold));

    let header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text("Active Scenario Routes & Quick Connect")
                .font(ty::SECONDARY_SEMIBOLD)
                .color(t.text_strong)
                .single_line(),
        )
        .child(kumo_ghost_button(
            k,
            t,
            "overview-open-routing",
            "Configure",
            ButtonSize::Sm,
            |st: &mut AppState, tx: &mut Tx| {
                tx.instant();
                st.page = NavPage::Routing;
            },
        ));

    let scenarios: [(&str, Option<&str>, Option<&str>); 6] = [
        ("Default", sc.default.as_deref(), None),
        ("Think", sc.think.as_deref(), Some("Reasoning")),
        (
            "Long Context",
            sc.long_context.as_deref(),
            Some(long_ctx_note.as_str()),
        ),
        ("Background", sc.background.as_deref(), Some("Low cost")),
        ("Web Search", sc.web_search.as_deref(), Some("Live web")),
        ("Image", sc.image.as_deref(), Some("Vision")),
    ];

    let mut table = col().w_full().gap(2.0);
    for (idx, (name, target, hint)) in scenarios.into_iter().enumerate() {
        let mut name_col = row().items_center().gap(6.0).w(148.0).child(
            text(name)
                .font(ty::SECONDARY_MEDIUM)
                .color(t.text_default)
                .single_line(),
        );
        if let Some(h) = hint {
            name_col = name_col.child(
                text(h)
                    .font(tabular(ty::CAPTION))
                    .color(t.text_subtle)
                    .single_line(),
            );
        }

        let target_badge = match target {
            Some(val) if !val.trim().is_empty() => row()
                .items_center()
                .min_w(0.0)
                .shrink()
                .px(8.0)
                .py(3.0)
                .radius(k.radius.sm)
                .fill(t.tint)
                .border(1.0, t.hairline)
                .child(text(val).font(ty::MONO_SM).color(t.text_strong).truncate()),
            _ => row().items_center().child(
                text("Unset (uses Default)")
                    .font(ty::CAPTION)
                    .color(t.text_placeholder)
                    .single_line(),
            ),
        };

        let mut row_el = row()
            .key(format!("overview-scenario-{idx}"))
            .w_full()
            .items_center()
            .justify_between()
            .gap(12.0)
            .py(6.0);
        if idx > 0 {
            row_el = row_el.border_sides([1.0, 0.0, 0.0, 0.0], t.hairline);
        }
        table = table.child(row_el.child(name_col).child(target_badge));
    }

    let base = s.gateway_base_url();
    let anthropic_cmd = format!("export ANTHROPIC_BASE_URL={base}");
    let openai_cmd = format!("export OPENAI_BASE_URL={base}/v1");

    let quick_connect = col()
        .w_full()
        .gap(8.0)
        .pt(12.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.hairline)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .child(
                    text("Quick Connect")
                        .font(ty::CAPTION_SEMIBOLD)
                        .color(t.text_subtle)
                        .single_line(),
                )
                .child(
                    text("Anthropic Messages & OpenAI Chat/Responses")
                        .font(ty::CAPTION)
                        .color(t.text_placeholder)
                        .single_line(),
                ),
        )
        .child(copy_command_row(
            s,
            k,
            t,
            "overview-copy-anthropic",
            "Claude",
            &anthropic_cmd,
        ))
        .child(copy_command_row(
            s,
            k,
            t,
            "overview-copy-openai",
            "OpenAI",
            &openai_cmd,
        ));

    layer_card(
        t,
        Some(header),
        col().w_full().gap(10.0).child(table).child(quick_connect),
    )
}

fn copy_command_row(
    s: &AppState,
    k: &Kit,
    t: &KumoTokens,
    copy_key: &'static str,
    tag: &str,
    command: &str,
) -> El {
    let copied = s.is_copied(copy_key);
    let cmd_owned = command.to_string();

    let copy_btn = row()
        .key(format!("{copy_key}-btn"))
        .role("button")
        .h(26.0)
        .px(9.0)
        .items_center()
        .gap(5.0)
        .radius(k.radius.sm)
        .continuous_corners()
        .fill(if copied { t.success_tint } else { t.control })
        .hover_fill(if copied { t.success_tint } else { t.fill_hover })
        .border(
            1.0,
            if copied {
                t.success.alpha(0.30)
            } else {
                t.line
            },
        )
        .cursor(Cursor::Pointer)
        .press_scale(motion::PRESS_SCALE)
        .hover_motion(motion::INSTANT, motion::HOVER_EXIT)
        .press_motion(motion::INSTANT, motion::SNAP)
        .on_press(move |st: &mut AppState, tx: &mut Tx| {
            tx.copy(cmd_owned.clone());
            st.mark_copied(copy_key);
            tx.wake_after_key(COPY_RESET_WAKE, Duration::from_secs(2));
        })
        .child(
            icon(if copied { k.glyph.check } else { k.glyph.copy }, 12.0).color(if copied {
                t.success_text
            } else {
                t.text_subtle
            }),
        )
        .child(
            text(if copied { "Copied" } else { "Copy" })
                .font(ty::CAPTION_MEDIUM)
                .color(if copied {
                    t.success_text
                } else {
                    t.text_default
                })
                .single_line(),
        );

    row()
        .key(format!("{copy_key}-row"))
        .w_full()
        .items_center()
        .justify_between()
        .gap(10.0)
        .px(10.0)
        .py(7.0)
        .radius(k.radius.md)
        .continuous_corners()
        .fill(t.recessed)
        .border(1.0, t.hairline)
        .child(
            row()
                .items_center()
                .gap(8.0)
                .grow(1.0)
                .min_w(0.0)
                .child(
                    row()
                        .h(20.0)
                        .px(6.0)
                        .center()
                        .radius(k.radius.xs)
                        .fill(t.base)
                        .border(1.0, t.hairline)
                        .child(
                            text(tag)
                                .font(ty::CAPTION_MEDIUM)
                                .color(t.text_subtle)
                                .single_line(),
                        ),
                )
                .child(
                    text(command)
                        .font(ty::MONO_SM)
                        .color(t.text_default)
                        .truncate(),
                ),
        )
        .child(copy_btn)
}

fn build_circuit_health_card(s: &AppState, k: &Kit, t: &KumoTokens) -> El {
    // Synthesize fallback snapshots from configured providers if live health hasn't arrived yet.
    let fallback_snaps: Vec<ProviderHealthSnapshot> = if s.health.is_empty() {
        s.config
            .providers
            .iter()
            .map(|acct| ProviderHealthSnapshot {
                account_id: acct.id.clone(),
                provider_id: acct.provider_id.clone(),
                label: acct.label.clone(),
                enabled: acct.enabled,
                circuit_state: CircuitState::Closed,
                consecutive_failures: 0,
                cooldown_until: None,
                last_success_at: None,
                last_failure_at: None,
                last_error: None,
                avg_latency_ms: None,
                requests_last_minute: 0,
                tokens_last_minute: 0,
                daily_spend_usd: 0.0,
                quota_remaining_pct: None,
            })
            .collect()
    } else {
        Vec::new()
    };

    let snapshots: &[ProviderHealthSnapshot] = if s.health.is_empty() {
        &fallback_snaps
    } else {
        &s.health
    };

    let total_active = snapshots.iter().filter(|h| h.enabled).count();
    let healthy = snapshots
        .iter()
        .filter(|h| h.enabled && h.circuit_state == CircuitState::Closed)
        .count();
    let summary_label = format!("{healthy}/{total_active} Healthy");
    let summary_tone = if total_active == 0 {
        StatusTone::Neutral
    } else if healthy == total_active {
        StatusTone::Success
    } else if healthy > 0 {
        StatusTone::Warning
    } else {
        StatusTone::Danger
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
                .min_w(0.0)
                .shrink()
                .child(
                    text("Provider Circuit Health")
                        .font(ty::SECONDARY_SEMIBOLD)
                        .color(t.text_strong)
                        .single_line(),
                )
                .child(status_pill(k, t, &summary_label, summary_tone)),
        )
        .child(kumo_ghost_button(
            k,
            t,
            "overview-open-providers",
            "Manage",
            ButtonSize::Sm,
            |st: &mut AppState, tx: &mut Tx| {
                tx.instant();
                st.page = NavPage::Providers;
            },
        ));

    let body = if snapshots.is_empty() {
        empty_state(
            k,
            t,
            "No provider accounts configured",
            "Connect any of the 574 built-in AI providers or discover local models to begin routing.",
            Some(kumo_secondary_button(
                k,
                t,
                "overview-empty-add-provider",
                "Browse Providers",
                ButtonSize::Sm,
                |st: &mut AppState, tx: &mut Tx| {
                    tx.instant();
                    st.page = NavPage::Providers;
                },
            )),
        )
    } else {
        let mut list = col().w_full().gap(2.0);
        for (idx, snap) in snapshots.iter().enumerate() {
            list = list.child(build_circuit_row(k, t, idx, snap));
        }
        list
    };

    layer_card(t, Some(header), body)
}

fn build_circuit_row(k: &Kit, t: &KumoTokens, idx: usize, snap: &ProviderHealthSnapshot) -> El {
    let (pill_label, pill_tone) = if !snap.enabled {
        ("Disabled", StatusTone::Neutral)
    } else {
        match snap.circuit_state {
            CircuitState::Closed if snap.consecutive_failures > 0 => {
                ("Degraded", StatusTone::Warning)
            }
            CircuitState::Closed => ("Closed", StatusTone::Success),
            CircuitState::HalfOpen => ("Half-Open", StatusTone::Warning),
            CircuitState::Open => ("Open", StatusTone::Danger),
        }
    };

    let needs_reset = snap.circuit_state != CircuitState::Closed || snap.consecutive_failures > 0;
    let latency_text = match snap.avg_latency_ms {
        Some(ms) if ms > 0.0 => format!("{ms:.0} ms"),
        _ => "—".to_string(),
    };

    let mut info_col = col().grow(1.0).min_w(0.0).gap(2.0).child(
        row()
            .items_center()
            .gap(6.0)
            .min_w(0.0)
            .child(
                text(&snap.label)
                    .font(ty::SECONDARY_MEDIUM)
                    .color(t.text_strong)
                    .truncate(),
            )
            .child(
                text(&snap.provider_id)
                    .font(ty::MONO_SM)
                    .color(t.text_subtle)
                    .single_line(),
            ),
    );

    if let Some(err) = snap.last_error.as_deref().filter(|e| !e.trim().is_empty()) {
        info_col = info_col.child(text(err).font(ty::CAPTION).color(t.danger_text).truncate());
    } else {
        let meta = format!(
            "{} rpm · {}",
            format_u64_commas(snap.requests_last_minute),
            format_cost_usd(snap.daily_spend_usd)
        );
        info_col = info_col.child(
            text(meta)
                .font(tabular(ty::CAPTION))
                .color(t.text_subtle)
                .single_line(),
        );
    }

    let mut right = row()
        .items_center()
        .gap(8.0)
        .child(
            text(latency_text)
                .font(tabular(ty::MONO_SM))
                .color(t.text_subtle)
                .single_line(),
        )
        .child(status_pill(k, t, pill_label, pill_tone));

    if needs_reset {
        let acct_id = snap.account_id.clone();
        let label = snap.label.clone();
        right = right.child(kumo_secondary_button(
            k,
            t,
            format!("overview-reset-circuit-{}", snap.account_id),
            "Reset",
            ButtonSize::Sm,
            move |st: &mut AppState| {
                if let Some(entry) = st.health.iter_mut().find(|h| h.account_id == acct_id) {
                    entry.circuit_state = CircuitState::Closed;
                    entry.consecutive_failures = 0;
                    entry.cooldown_until = None;
                    entry.last_error = None;
                }
                st.send_cmd(BackendCommand::ResetCircuit(acct_id.clone()));
                st.push_toast(
                    "Circuit breaker reset",
                    Some(format!("{label} returned to Closed state")),
                    StatusTone::Success,
                );
            },
        ));
    }

    let mut item = row()
        .key(format!("overview-health-{}", snap.account_id))
        .w_full()
        .items_center()
        .justify_between()
        .gap(10.0)
        .py(8.0);
    if idx > 0 {
        item = item.border_sides([1.0, 0.0, 0.0, 0.0], t.hairline);
    }

    item.child(
        row()
            .items_center()
            .gap(10.0)
            .grow(1.0)
            .min_w(0.0)
            .child(provider_icon_el(k, t, &snap.provider_id, &snap.label, 28.0))
            .child(info_col),
    )
    .child(right)
}

// ── 5. Recent Live Requests Preview ────────────────────────────────────────────

fn build_recent_requests_card(s: &AppState, k: &Kit, t: &KumoTokens) -> El {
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
                    text("Recent Live Requests")
                        .font(ty::SECONDARY_SEMIBOLD)
                        .color(t.text_strong)
                        .single_line(),
                )
                .child(
                    text("Click any request to inspect wire payload & trace")
                        .font(ty::CAPTION)
                        .color(t.text_subtle)
                        .single_line(),
                ),
        )
        .child(kumo_ghost_button(
            k,
            t,
            "overview-view-all-logs",
            "View all logs",
            ButtonSize::Sm,
            |st: &mut AppState, tx: &mut Tx| {
                tx.instant();
                st.page = NavPage::Logs;
            },
        ));

    let body = if s.logs.is_empty() {
        empty_state(
            k,
            t,
            "Waiting for gateway traffic",
            "Requests routed through Ultimate Router appear here in real time with latency, token, and trace details.",
            None,
        )
    } else {
        let col_headers = row()
            .key("overview-logs-thead")
            .w_full()
            .items_center()
            .gap(12.0)
            .px(8.0)
            .pb(8.0)
            .border_sides([0.0, 0.0, 1.0, 0.0], t.hairline)
            .child(
                text("Time")
                    .font(ty::CAPTION_SEMIBOLD)
                    .color(t.text_subtle)
                    .w(68.0)
                    .single_line(),
            )
            .child(
                text("Status")
                    .font(ty::CAPTION_SEMIBOLD)
                    .color(t.text_subtle)
                    .w(64.0)
                    .single_line(),
            )
            .child(
                text("Provider & Model")
                    .font(ty::CAPTION_SEMIBOLD)
                    .color(t.text_subtle)
                    .grow(1.0)
                    .min_w(0.0)
                    .single_line(),
            )
            .child(
                text("Scenario")
                    .font(ty::CAPTION_SEMIBOLD)
                    .color(t.text_subtle)
                    .w(108.0)
                    .single_line(),
            )
            .child(
                text("Tokens")
                    .font(ty::CAPTION_SEMIBOLD)
                    .color(t.text_subtle)
                    .w(72.0)
                    .single_line(),
            )
            .child(
                text("Cost")
                    .font(ty::CAPTION_SEMIBOLD)
                    .color(t.text_subtle)
                    .w(72.0)
                    .single_line(),
            )
            .child(
                text("Latency")
                    .font(ty::CAPTION_SEMIBOLD)
                    .color(t.text_subtle)
                    .w(72.0)
                    .single_line(),
            );

        let mut rows = col().w_full().gap(2.0).child(col_headers);
        for entry in s.logs.iter().take(6) {
            rows = rows.child(build_recent_log_row(k, t, entry));
        }
        rows
    };

    layer_card(t, Some(header), body)
}

fn build_recent_log_row(k: &Kit, t: &KumoTokens, entry: &RequestLogEntry) -> El {
    let time_str = entry.timestamp.format("%H:%M:%S").to_string();
    let status_tone = if entry.status_code >= 200 && entry.status_code < 300 {
        StatusTone::Success
    } else if entry.status_code >= 300 && entry.status_code < 400 {
        StatusTone::Info
    } else if entry.status_code == 429 {
        StatusTone::Warning
    } else {
        StatusTone::Danger
    };
    let status_label = if entry.status_code == 0 {
        "ERR".to_string()
    } else {
        entry.status_code.to_string()
    };

    let scenario_label = entry.scenario.as_deref().unwrap_or("default");
    let log_id = entry.id.clone();

    row()
        .key(format!("overview-log-{}", entry.id))
        .role("button")
        .w_full()
        .items_center()
        .gap(12.0)
        .px(8.0)
        .py(8.0)
        .radius(k.radius.sm)
        .continuous_corners()
        .hover_fill(t.tint)
        .press_fill(t.fill)
        .hover_motion(motion::INSTANT, motion::HOVER_EXIT)
        .press_motion(motion::INSTANT, motion::SNAP)
        .cursor(Cursor::Pointer)
        .on_press(move |st: &mut AppState, tx: &mut Tx| {
            tx.instant();
            st.select_log(log_id.clone());
            st.page = NavPage::Logs;
        })
        .child(
            text(time_str)
                .font(tabular(ty::MONO_SM))
                .color(t.text_subtle)
                .w(68.0)
                .single_line(),
        )
        .child(
            row()
                .w(64.0)
                .items_center()
                .child(status_pill(k, t, &status_label, status_tone)),
        )
        .child(
            row()
                .grow(1.0)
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
                    text(format!("{}/{}", entry.provider_id, entry.resolved_model))
                        .font(ty::MONO_SM)
                        .color(t.text_strong)
                        .truncate(),
                ),
        )
        .child(row().w(108.0).items_center().child(status_pill(
            k,
            t,
            scenario_label,
            scenario_tone(scenario_label),
        )))
        .child(
            text(format_tokens_compact(entry.usage.total_tokens))
                .font(tabular(ty::MONO_SM))
                .color(t.text_default)
                .w(72.0)
                .single_line(),
        )
        .child(
            text(format_cost_usd(entry.cost_usd))
                .font(tabular(ty::MONO_SM))
                .color(t.text_default)
                .w(72.0)
                .single_line(),
        )
        .child(
            text(format!("{} ms", entry.latency_ms))
                .font(tabular(ty::MONO_SM))
                .color(t.text_subtle)
                .w(72.0)
                .single_line(),
        )
}

// ── Shared Formatting Helpers ──────────────────────────────────────────────────

fn mini_stat(t: &KumoTokens, label: &str, value: String) -> El {
    col()
        .grow(1.0)
        .min_w(0.0)
        .gap(3.0)
        .child(
            text(label)
                .font(ty::CAPTION)
                .color(t.text_subtle)
                .truncate(),
        )
        .child(
            text(value)
                .font(tabular(ty::CAPTION_MEDIUM))
                .color(t.text_strong)
                .truncate(),
        )
}

fn scenario_tone(scenario: &str) -> StatusTone {
    match scenario {
        "think" | "reasoning" => StatusTone::Brand,
        "long-context" | "long_context" => StatusTone::Info,
        "web-search" | "web_search" => StatusTone::Orange,
        "background" => StatusTone::Neutral,
        "image" | "vision" => StatusTone::Success,
        _ => StatusTone::Neutral,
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

fn format_uptime(secs: u64) -> String {
    if secs == 0 {
        return "0m".to_string();
    }
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {mins}m")
    } else {
        format!("{mins}m")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{kumo_kit, kumo_tokens};
    use rune::{Cx, Env, Runtime};

    fn render_overview_root(s: &AppState, _cx: &mut Cx<AppState>) -> El {
        let dark = s.is_dark(false);
        let k = kumo_kit(dark);
        let t = kumo_tokens(dark);
        let mut layer = Vec::new();
        let root = view(s, k, &t, &mut layer);
        assert!(layer.is_empty());
        root
    }

    #[test]
    fn overview_renders_cleanly_in_light_and_dark_with_unique_keys() {
        for dark in [false, true] {
            let mut state = AppState::demo_seeded();
            state.theme_override = Some(dark);
            let mut rt = Runtime::new(
                state,
                render_overview_root,
                (1280.0, 900.0),
                Env::new(dark, 2.0),
            );
            rt.frame(0.0);

            assert!(
                rt.duplicate_keys().is_empty(),
                "overview had duplicate keys (dark={dark}): {:?}",
                rt.duplicate_keys()
            );
            assert!(rt.find("view-overview").is_some());
            assert!(rt.find("overview-kpi-row").is_some());
            assert!(rt.find("overview-charts-row").is_some());
            assert!(rt.find("overview-ops-row").is_some());
            assert!(rt.find("overview-line-throughput").is_some());
            assert!(rt.find("overview-bar-providers").is_some());
        }
    }

    #[test]
    fn overview_interactions_toggle_gateway_copy_and_jump_to_log() {
        let mut rt = Runtime::new(
            AppState::demo_seeded(),
            render_overview_root,
            (1280.0, 1600.0),
            Env::new(false, 2.0),
        );
        rt.frame(0.0);

        assert!(rt.state.gateway_running);
        rt.click("overview-gateway-switch");
        assert!(!rt.state.gateway_running);

        rt.click("overview-copy-anthropic-btn");
        assert!(rt.state.is_copied("overview-copy-anthropic"));

        // Clicking a recent request row jumps straight to NavPage::Logs with that log selected.
        let first_log_id = rt.state.logs[0].id.clone();
        rt.click(&format!("overview-log-{first_log_id}"));
        assert_eq!(rt.state.page, NavPage::Logs);
        assert_eq!(
            rt.state.selected_log_id.as_deref(),
            Some(first_log_id.as_str())
        );
    }

    #[test]
    fn overview_renders_empty_state_cleanly() {
        let mut rt = Runtime::new(
            AppState::new(),
            render_overview_root,
            (1280.0, 860.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);

        assert!(rt.duplicate_keys().is_empty());
        assert!(rt.find("view-overview").is_some());
        assert!(rt.find("overview-gateway-switch").is_some());
        assert!(rt.find("overview-get-started").is_some());
        assert!(rt.find("overview-charts-row").is_none());
        rt.click("overview-start-setup");
        assert_eq!(rt.state.page, NavPage::Providers);
    }

    #[test]
    fn format_helpers_produce_expected_output() {
        assert_eq!(format_u64_commas(0), "0");
        assert_eq!(format_u64_commas(3668), "3,668");
        assert_eq!(format_u64_commas(1_234_567), "1,234,567");
        assert_eq!(format_uptime(0), "0m");
        assert_eq!(format_uptime(4 * 86_400 + 7 * 3_600 + 23 * 60), "4d 7h");
        assert_eq!(format_uptime(3_600 + 12 * 60), "1h 12m");
    }
}
