//! Usage, Token Breakdown & Cost Analytics (`views/usage.rs`).
//!
//! 24-hour spend KPIs, prompt-cache & reasoning token accounting, provider spend bar chart +
//! share meters, Top Models cost & efficiency table, and per-account daily budget & RPM/TPM
//! quota meters.

use std::collections::HashMap;

use rune::{Align, El, ScrollSpec, col, row, text};
use rune_kit::{Badge, BadgeVariant, BarChart, Divider, Kit};
use ur_core::{
    CircuitState, ModelUsageBreakdown, ProviderAccountConfig, ProviderHealthSnapshot,
    ProviderUsageBreakdown,
};
use ur_providers::ProviderRegistry;

use crate::components::{
    StatusTone, empty_state, kpi_card, layer_card, provider_icon_el, quota_meter, section_header,
    status_pill,
};
use crate::state::{AppState, format_cost_usd, format_tokens_compact};
use crate::theme::{KumoTokens, tabular, ty};

/// Render the Usage, Token Breakdown & Cost Analytics studio view.
pub fn view(s: &AppState, k: &Kit, t: &KumoTokens, _layer: &mut Vec<El>) -> El {
    let u = &s.usage;

    let success_rate = if u.total_requests > 0 {
        (u.successful_requests as f64 / u.total_requests as f64) * 100.0
    } else {
        100.0
    };
    let success_tone = if u.total_requests == 0 {
        StatusTone::Neutral
    } else if success_rate >= 99.0 {
        StatusTone::Success
    } else if success_rate >= 95.0 {
        StatusTone::Warning
    } else {
        StatusTone::Danger
    };

    let header = section_header(
        k,
        t,
        "Usage & Cost Analytics",
        "24-hour spend attribution, prompt cache savings, model efficiency, and per-account daily budget meters.",
        Some(
            row()
                .items_center()
                .gap(8.0)
                .child(status_pill(
                    k,
                    t,
                    &format!("{} Requests", format_u64_commas(u.total_requests)),
                    StatusTone::Neutral,
                ))
                .child(status_pill(
                    k,
                    t,
                    &format!("{success_rate:.1}% OK"),
                    success_tone,
                ))
                .child(status_pill(
                    k,
                    t,
                    &format!("{:.0} ms avg", u.avg_latency_ms),
                    StatusTone::Info,
                )),
        ),
    );

    // ── 4 Equal-Width KPI Cards ──────────────────────────────────────────────
    let cache_plus_reasoning = u
        .total_cache_read_tokens
        .saturating_add(u.total_cache_write_tokens)
        .saturating_add(u.total_reasoning_tokens);
    let cache_hit_pct = if u.total_input_tokens > 0 {
        ((u.total_cache_read_tokens as f64 / u.total_input_tokens as f64) * 100.0).min(100.0)
    } else {
        0.0
    };
    let avg_cost_per_req = if u.total_requests > 0 {
        u.total_cost_usd / u.total_requests as f64
    } else {
        0.0
    };
    let spend_delta = format!("{}/req", format_cost_usd(avg_cost_per_req));
    let input_delta = format!("{} total", format_tokens_compact(u.total_tokens));
    let output_ratio = if u.total_tokens > 0 {
        (u.total_output_tokens as f64 / u.total_tokens as f64) * 100.0
    } else {
        0.0
    };
    let output_delta = format!("{output_ratio:.0}% share");
    let cache_delta = format!("{cache_hit_pct:.0}% cache hit");

    let kpi_row = row()
        .key("usage-kpi-row")
        .w_full()
        .gap(12.0)
        .child(col().grow(1.0).min_w(0.0).child(kpi_card(
            k,
            t,
            "Total Spend (24h)",
            format_cost_usd(u.total_cost_usd),
            Some((&spend_delta, StatusTone::Brand)),
            t.brand,
        )))
        .child(col().grow(1.0).min_w(0.0).child(kpi_card(
            k,
            t,
            "Input Tokens",
            format_tokens_compact(u.total_input_tokens),
            Some((&input_delta, StatusTone::Info)),
            t.chart[0],
        )))
        .child(col().grow(1.0).min_w(0.0).child(kpi_card(
            k,
            t,
            "Output Tokens",
            format_tokens_compact(u.total_output_tokens),
            Some((&output_delta, StatusTone::Orange)),
            t.chart[1],
        )))
        .child(col().grow(1.0).min_w(0.0).child(kpi_card(
            k,
            t,
            "Cache / Reasoning",
            format_tokens_compact(cache_plus_reasoning),
            Some((&cache_delta, StatusTone::Success)),
            t.success,
        )));

    // ── 2-Column Row: Provider Breakdown | Top Models Cost & Efficiency ─────
    let analytics_row = row()
        .key("usage-analytics-grid")
        .w_full()
        .items_start()
        .gap(16.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(provider_breakdown_card(s, k, t)),
        )
        .child(col().grow(1.0).min_w(0.0).child(top_models_card(s, k, t)));

    let scroll = col()
        .key("usage-scroll")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .gap(18.0)
        .pb(24.0)
        .child(header)
        .child(kpi_row)
        .child(analytics_row);

    col()
        .key("usage-view")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .child(scroll)
}

fn provider_breakdown_card(s: &AppState, k: &Kit, t: &KumoTokens) -> El {
    let mut providers: Vec<&ProviderUsageBreakdown> = s.usage.by_provider.values().collect();
    providers.sort_by(|a, b| {
        b.cost_usd
            .total_cmp(&a.cost_usd)
            .then_with(|| b.total_tokens.cmp(&a.total_tokens))
            .then_with(|| a.provider_id.cmp(&b.provider_id))
    });

    let card_header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text("Spend & Volume by Provider")
                .font(ty::CAPTION_SEMIBOLD)
                .color(t.text_subtle),
        )
        .child(
            text(format!("{} active", providers.len()))
                .font(tabular(ty::CAPTION_MEDIUM))
                .color(t.text_subtle),
        );

    if providers.is_empty() {
        return layer_card(
            t,
            Some(card_header),
            empty_state(
                k,
                t,
                "No provider usage recorded yet",
                "Send requests through the gateway to view per-provider spend, tokens, and error ratios.",
                None,
            ),
        );
    }

    let total_cost: f64 = providers.iter().map(|p| p.cost_usd.max(0.0)).sum();
    let total_tokens: u64 = providers.iter().map(|p| p.total_tokens).sum();
    let use_cost_metric = total_cost > 0.0;

    // Horizontal BarChart comparing top providers
    let mut chart = BarChart::new("usage-provider-bar-chart")
        .label(if use_cost_metric {
            "Provider spend comparison in USD"
        } else {
            "Provider token volume comparison"
        })
        .horizontal()
        .color(t.brand);

    chart = if use_cost_metric {
        chart.format(|v| format_cost_usd(f64::from(v)))
    } else {
        chart.format(|v| format_tokens_compact(v.max(0.0) as u64))
    };

    for row_data in providers.iter().take(7) {
        let display = provider_display_name(&row_data.provider_id);
        let value = if use_cost_metric {
            row_data.cost_usd as f32
        } else {
            row_data.total_tokens as f32
        };
        chart = chart.bar(display, value);
    }

    // Detailed per-provider rows with icon, metrics, and share quota_meter
    let mut rows_col = col().key("usage-provider-rows").w_full().gap(10.0);
    for (idx, item) in providers.iter().enumerate() {
        let display_name = provider_display_name(&item.provider_id);
        let share = if use_cost_metric && total_cost > 0.0 {
            (item.cost_usd / total_cost) as f32
        } else if total_tokens > 0 {
            (item.total_tokens as f64 / total_tokens as f64) as f32
        } else {
            0.0
        };
        let tone = match idx {
            0 => StatusTone::Brand,
            1 => StatusTone::Info,
            2 => StatusTone::Success,
            3 => StatusTone::Orange,
            _ => StatusTone::Neutral,
        };
        let share_pct = (share * 100.0).clamp(0.0, 100.0);

        let mut meta_left = row()
            .items_center()
            .gap(8.0)
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .child(provider_icon_el(
                k,
                t,
                &item.provider_id,
                &display_name,
                24.0,
            ))
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(1.0)
                    .child(
                        text(&display_name)
                            .font(ty::SECONDARY_MEDIUM)
                            .color(t.text_strong)
                            .truncate(),
                    )
                    .child(
                        text(format!(
                            "{} reqs · {} tok · {:.0} ms",
                            format_u64_commas(item.requests),
                            format_tokens_compact(item.total_tokens),
                            item.avg_latency_ms
                        ))
                        .font(tabular(ty::CAPTION))
                        .color(t.text_subtle)
                        .truncate(),
                    ),
            );

        if item.errors > 0 {
            meta_left = meta_left.child(
                Badge::new(format!("{} err", item.errors))
                    .variant(BadgeVariant::Danger)
                    .build(k),
            );
        }

        let provider_entry = col()
            .key(format!("usage-provider-{}", item.provider_id))
            .w_full()
            .gap(6.0)
            .padding(10.0)
            .radius(k.radius.md)
            .continuous_corners()
            .fill(t.elevated)
            .border(1.0, t.hairline)
            .child(
                row()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .child(meta_left)
                    .child(
                        text(format_cost_usd(item.cost_usd))
                            .font(tabular(ty::SECONDARY_SEMIBOLD))
                            .color(t.text_strong)
                            .single_line(),
                    ),
            )
            .child(quota_meter(
                k,
                t,
                if use_cost_metric {
                    "Spend share"
                } else {
                    "Token share"
                },
                &format!(
                    "{share_pct:.1}% · In {} / Out {}",
                    format_tokens_compact(item.input_tokens),
                    format_tokens_compact(item.output_tokens)
                ),
                share,
                tone,
            ));

        rows_col = rows_col.child(provider_entry);
    }

    let body = col()
        .w_full()
        .gap(14.0)
        .child(chart.build(k))
        .child(Divider::horizontal().build(k))
        .child(rows_col);

    layer_card(t, Some(card_header), body)
}

fn top_models_card(s: &AppState, k: &Kit, t: &KumoTokens) -> El {
    let mut models: Vec<&ModelUsageBreakdown> = s.usage.by_model.values().collect();
    models.sort_by(|a, b| {
        b.cost_usd
            .total_cmp(&a.cost_usd)
            .then_with(|| b.total_tokens.cmp(&a.total_tokens))
            .then_with(|| a.model.cmp(&b.model))
    });

    let card_header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text("Top Models Cost & Efficiency")
                .font(ty::CAPTION_SEMIBOLD)
                .color(t.text_subtle),
        )
        .child(
            text(format!("{} models", models.len()))
                .font(tabular(ty::CAPTION_MEDIUM))
                .color(t.text_subtle),
        );

    if models.is_empty() {
        return layer_card(
            t,
            Some(card_header),
            empty_state(
                k,
                t,
                "No model metrics yet",
                "Model-level token accounting and USD spend will appear once requests complete.",
                None,
            ),
        );
    }

    // Build quick lookup from configured accounts & recent logs for accurate model -> provider attribution.
    let model_provider_map = build_model_provider_map(s);

    let table_head = row()
        .key("usage-models-head")
        .w_full()
        .items_center()
        .gap(10.0)
        .px(8.0)
        .pb(8.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.hairline)
        .child(table_col_header("MODEL", t).grow(1.0).min_w(0.0))
        .child(table_col_header("PROVIDER", t).w(82.0))
        .child(table_col_header("REQS", t).w(48.0).align(Align::End))
        .child(table_col_header("IN / OUT", t).w(124.0).align(Align::End))
        .child(table_col_header("SPEND", t).w(66.0).align(Align::End));

    let mut rows = col().key("usage-models-rows").w_full().gap(4.0).pt(4.0);
    for (idx, m) in models.iter().enumerate() {
        let provider_id = model_provider_map
            .get(&m.model)
            .cloned()
            .unwrap_or_else(|| infer_provider_from_model(&m.model).to_string());
        let provider_name = provider_display_name(&provider_id);

        let row_bg = if idx % 2 == 1 {
            t.elevated
        } else {
            rune::Color::TRANSPARENT
        };

        let model_row = row()
            .key(format!("usage-model-row-{}", m.model))
            .w_full()
            .items_center()
            .gap(10.0)
            .px(8.0)
            .py(8.0)
            .radius(k.radius.sm)
            .continuous_corners()
            .fill(row_bg)
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        text(&m.model)
                            .font(ty::MONO)
                            .color(t.text_strong)
                            .truncate(),
                    )
                    .child(
                        text(format!("{:.0} ms avg latency", m.avg_latency_ms))
                            .font(tabular(ty::CAPTION))
                            .color(t.text_subtle)
                            .truncate(),
                    ),
            )
            .child(
                row()
                    .w(82.0)
                    .items_center()
                    .gap(6.0)
                    .min_w(0.0)
                    .child(provider_icon_el(k, t, &provider_id, &provider_name, 18.0))
                    .child(
                        text(&provider_id)
                            .font(ty::CAPTION_MEDIUM)
                            .color(t.text_default)
                            .truncate(),
                    ),
            )
            .child(
                text(format_u64_commas(m.requests))
                    .font(tabular(ty::MONO_SM))
                    .color(t.text_default)
                    .w(48.0)
                    .align(Align::End)
                    .single_line(),
            )
            .child(
                text(format!(
                    "{} / {}",
                    format_tokens_compact(m.input_tokens),
                    format_tokens_compact(m.output_tokens)
                ))
                .font(tabular(ty::MONO_SM))
                .color(t.text_subtle)
                .w(124.0)
                .align(Align::End)
                .single_line(),
            )
            .child(
                text(format_cost_usd(m.cost_usd))
                    .font(tabular(ty::MONO_MEDIUM))
                    .color(t.text_strong)
                    .w(66.0)
                    .align(Align::End)
                    .single_line(),
            );

        rows = rows.child(model_row);
    }

    // Cache & reasoning summary callout strip at bottom of model table
    let token_breakdown_strip = row()
        .key("usage-token-strip")
        .w_full()
        .items_center()
        .justify_between()
        .flex_wrap()
        .gap(10.0)
        .padding(10.0)
        .radius(k.radius.md)
        .continuous_corners()
        .fill(t.elevated)
        .border(1.0, t.hairline)
        .child(mini_token_pill(
            t,
            "Cache Read",
            format_tokens_compact(s.usage.total_cache_read_tokens),
            t.success,
        ))
        .child(mini_token_pill(
            t,
            "Cache Write",
            format_tokens_compact(s.usage.total_cache_write_tokens),
            t.chart[4],
        ))
        .child(mini_token_pill(
            t,
            "Reasoning",
            format_tokens_compact(s.usage.total_reasoning_tokens),
            t.chart[3],
        ))
        .child(mini_token_pill(
            t,
            "Failed Reqs",
            format_u64_commas(s.usage.failed_requests),
            if s.usage.failed_requests > 0 {
                t.danger
            } else {
                t.text_subtle
            },
        ));

    let body = col()
        .w_full()
        .gap(10.0)
        .child(table_head)
        .child(rows)
        .child(Divider::horizontal().build(k))
        .child(token_breakdown_strip);

    layer_card(t, Some(card_header), body)
}

pub fn quotas(s: &AppState, k: &Kit, t: &KumoTokens) -> El {
    use crate::components::{ButtonSize, kumo_secondary_button};
    let refresh = kumo_secondary_button(
        k,
        t,
        "refresh-quotas",
        "Refresh quotas",
        ButtonSize::Sm,
        |st: &mut AppState| st.send_cmd(crate::state::BackendCommand::RefreshQuotas),
    );
    let groups = quota_groups(&s.config.providers);
    let live = groups
        .values()
        .flatten()
        .any(|a| crate::quota::supported(a));
    let mut page = col()
        .key("quota-tracker")
        .w_full()
        .gap(18.0)
        .pb(24.0)
        .child(section_header(
            k,
            t,
            "Quota Tracker",
            if live {
                "Provider balances · checked every five minutes"
            } else {
                "Local budgets and rate limits"
            },
            live.then_some(refresh),
        ));
    if groups.is_empty() {
        return page.child(empty_state(
            k,
            t,
            "No quotas to display",
            "Connect an account that reports a balance or set a local limit in Providers.",
            None,
        ));
    }
    let health: HashMap<_, _> = s
        .health
        .iter()
        .map(|h| (h.account_id.as_str(), h))
        .collect();
    for (provider, accounts) in groups {
        let name = provider_display_name(provider);
        let count = match accounts.len() {
            1 => "1 account".to_owned(),
            n => format!("{n} accounts"),
        };
        let header = row()
            .w_full()
            .items_center()
            .gap(9.0)
            .child(provider_icon_el(k, t, provider, &name, 26.0))
            .child(
                text(&name)
                    .font(ty::SECONDARY_SEMIBOLD)
                    .color(t.text_strong)
                    .grow(1.0)
                    .truncate(),
            )
            .child(status_pill(k, t, &count, StatusTone::Neutral));
        let mut body = col().w_full().gap(14.0);
        for (index, a) in accounts
            .iter()
            .filter(|a| crate::quota::supported(a))
            .enumerate()
        {
            if index > 0 {
                body = body.child(Divider::horizontal().build(k));
            }
            body = body.child(provider_quota_row(s, k, t, a));
        }
        let limited: Vec<_> = accounts
            .into_iter()
            .filter(|a| has_local_limit(a))
            .collect();
        if !limited.is_empty() {
            body = body.child(local_limits(k, t, &health, limited));
        }
        page =
            page.child(layer_card(t, Some(header), body).key(format!("quota-provider-{provider}")));
    }
    page
}

fn quota_groups(
    accounts: &[ProviderAccountConfig],
) -> std::collections::BTreeMap<&str, Vec<&ProviderAccountConfig>> {
    let mut groups = std::collections::BTreeMap::new();
    for account in accounts {
        if crate::quota::supported(account) || has_local_limit(account) {
            groups
                .entry(account.provider_id.as_str())
                .or_insert_with(Vec::new)
                .push(account);
        }
    }
    groups
}

fn provider_quota_row(s: &AppState, k: &Kit, t: &KumoTokens, a: &ProviderAccountConfig) -> El {
    let summary = s
        .account_quotas
        .get(&a.id)
        .map(String::as_str)
        .unwrap_or("Checking quota…");
    let mut detail = col().grow(1.0).min_w(0.0).gap(5.0);
    for line in summary.split("  /  ") {
        if let Some((name, rest)) = line.split_once(": ")
            && let Some((value, _)) = rest.split_once("% left")
            && let Ok(pct) = value.parse::<f32>()
        {
            detail = detail.child(quota_meter(
                k,
                t,
                name,
                rest,
                pct / 100.0,
                if pct < 10.0 {
                    StatusTone::Danger
                } else {
                    StatusTone::Success
                },
            ));
        } else {
            detail = detail.child(text(line).font(ty::SECONDARY).color(t.text_default).wrap());
        }
    }
    let mut identity = col()
        .w(192.0)
        .gap(3.0)
        .child(
            text(&a.label)
                .font(ty::SECONDARY_SEMIBOLD)
                .color(t.text_strong)
                .truncate(),
        )
        .child(
            text(crate::quota::reference(a))
                .font(ty::CAPTION)
                .color(t.text_subtle),
        );
    if let Some(hint) = s.account_identities.get(&a.id) {
        identity = identity.child(text(hint).font(ty::CAPTION).color(t.text_subtle).wrap());
    }
    row()
        .key(format!("quota-{}", a.id))
        .w_full()
        .gap(12.0)
        .items_center()
        .child(identity)
        .child(detail)
}

fn has_local_limit(a: &ProviderAccountConfig) -> bool {
    a.enabled
        && (a.daily_budget_usd.is_some_and(|n| n > 0.0)
            || a.quota_rpm.is_some_and(|n| n > 0)
            || a.quota_tpm.is_some_and(|n| n > 0))
}

fn local_limits(
    k: &Kit,
    t: &KumoTokens,
    health_by_id: &HashMap<&str, &ProviderHealthSnapshot>,
    limited: Vec<&ProviderAccountConfig>,
) -> El {
    let capped = limited
        .iter()
        .filter(|a| a.daily_budget_usd.is_some_and(|v| v > 0.0));
    let total_daily_budget: f64 = capped.clone().filter_map(|a| a.daily_budget_usd).sum();
    let total_daily_spend: f64 = capped
        .filter_map(|a| health_by_id.get(a.id.as_str()))
        .map(|h| h.daily_spend_usd.max(0.0))
        .sum();

    let budget_summary = if total_daily_budget > 0.0 {
        format!(
            "{} / {} daily cap",
            format_cost_usd(total_daily_spend),
            format_cost_usd(total_daily_budget)
        )
    } else {
        format!("{} with local limits", limited.len())
    };

    let card_header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text("Local budgets and rate limits")
                .font(ty::CAPTION_SEMIBOLD)
                .color(t.text_subtle),
        )
        .child(status_pill(k, t, &budget_summary, StatusTone::Neutral));

    let mut list = col().w_full().gap(10.0).child(card_header);
    for acct in limited {
        let snap = health_by_id.get(acct.id.as_str()).copied();
        list = list.child(account_quota_row(k, t, acct, snap));
    }

    list
}

fn account_quota_row(
    k: &Kit,
    t: &KumoTokens,
    acct: &ProviderAccountConfig,
    snap: Option<&ProviderHealthSnapshot>,
) -> El {
    let spend = snap.map_or(0.0, |h| h.daily_spend_usd.max(0.0));
    let rpm_used = snap.map_or(0, |h| h.requests_last_minute);
    let tpm_used = snap.map_or(0, |h| h.tokens_last_minute);
    let latency = snap.and_then(|h| h.avg_latency_ms);
    let circuit = snap.map_or(CircuitState::Closed, |h| h.circuit_state);

    let (circuit_label, circuit_tone) = if !acct.enabled {
        ("Disabled", StatusTone::Neutral)
    } else {
        match circuit {
            CircuitState::Closed => ("Healthy", StatusTone::Success),
            CircuitState::HalfOpen => ("Half-Open", StatusTone::Warning),
            CircuitState::Open => ("Circuit Open", StatusTone::Danger),
        }
    };

    let (budget_frac, budget_text, budget_tone) = match acct.daily_budget_usd {
        Some(limit) if limit > 0.0 => {
            let frac = (spend / limit) as f32;
            let pct = (frac * 100.0).clamp(0.0, 999.0);
            let tone = if frac >= 0.90 {
                StatusTone::Danger
            } else if frac >= 0.70 {
                StatusTone::Warning
            } else {
                StatusTone::Brand
            };
            (
                frac,
                format!(
                    "{} / {} ({pct:.0}%)",
                    format_cost_usd(spend),
                    format_cost_usd(limit)
                ),
                tone,
            )
        }
        _ => (
            0.0,
            format!("{} · Uncapped", format_cost_usd(spend)),
            StatusTone::Neutral,
        ),
    };

    let (rpm_frac, rpm_text, rpm_tone) = match acct.quota_rpm {
        Some(limit) if limit > 0 => {
            let frac = (rpm_used as f64 / f64::from(limit)) as f32;
            let tone = if frac >= 0.85 {
                StatusTone::Danger
            } else if frac >= 0.65 {
                StatusTone::Warning
            } else {
                StatusTone::Info
            };
            (
                frac,
                format!("{} / {} RPM", format_u64_commas(rpm_used), limit),
                tone,
            )
        }
        _ => (
            0.0,
            format!("{} RPM · No cap", format_u64_commas(rpm_used)),
            StatusTone::Neutral,
        ),
    };

    let (tpm_frac, tpm_text, tpm_tone) = match acct.quota_tpm {
        Some(limit) if limit > 0 => {
            let frac = (tpm_used as f64 / limit as f64) as f32;
            let tone = if frac >= 0.85 {
                StatusTone::Danger
            } else if frac >= 0.65 {
                StatusTone::Warning
            } else {
                StatusTone::Success
            };
            (
                frac,
                format!(
                    "{} / {} TPM",
                    format_tokens_compact(tpm_used),
                    format_tokens_compact(limit)
                ),
                tone,
            )
        }
        _ => (
            0.0,
            format!("{} TPM · No cap", format_tokens_compact(tpm_used)),
            StatusTone::Neutral,
        ),
    };

    let mut top = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(10.0)
        .child(
            row()
                .items_center()
                .gap(9.0)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(provider_icon_el(k, t, &acct.provider_id, &acct.label, 26.0))
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(1.0)
                        .child(
                            text(&acct.label)
                                .font(ty::SECONDARY_SEMIBOLD)
                                .color(t.text_strong)
                                .truncate(),
                        )
                        .child(
                            text(crate::quota::reference(acct))
                                .font(ty::MONO_SM)
                                .color(t.text_subtle)
                                .truncate(),
                        ),
                ),
        );

    let mut right_pills = row().items_center().gap(6.0);
    if let Some(ms) = latency {
        right_pills = right_pills.child(
            Badge::new(format!("{ms:.0} ms"))
                .mono()
                .variant(BadgeVariant::Subtle)
                .build(k),
        );
    }
    if let Some(rem) = snap.and_then(|h| h.quota_remaining_pct) {
        right_pills = right_pills.child(
            Badge::new(format!("{rem:.0}% local headroom"))
                .mono()
                .variant(if rem <= 20.0 {
                    BadgeVariant::Warning
                } else {
                    BadgeVariant::Neutral
                })
                .build(k),
        );
    }
    right_pills = right_pills.child(status_pill(k, t, circuit_label, circuit_tone));
    top = top.child(right_pills);

    let mut meters = row().w_full().gap(14.0);
    for (enabled, name, label, fraction, tone) in [
        (
            acct.daily_budget_usd.is_some_and(|v| v > 0.0),
            "Daily Budget",
            budget_text,
            budget_frac,
            budget_tone,
        ),
        (
            acct.quota_rpm.is_some_and(|v| v > 0),
            "RPM",
            rpm_text,
            rpm_frac,
            rpm_tone,
        ),
        (
            acct.quota_tpm.is_some_and(|v| v > 0),
            "TPM",
            tpm_text,
            tpm_frac,
            tpm_tone,
        ),
    ] {
        if enabled {
            meters = meters.child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .child(quota_meter(k, t, name, &label, fraction, tone)),
            );
        }
    }

    col()
        .key(format!("usage-account-{}", acct.id))
        .w_full()
        .padding(12.0)
        .gap(10.0)
        .radius(k.radius.md)
        .continuous_corners()
        .fill(t.elevated)
        .border(1.0, t.hairline)
        .child(top)
        .child(meters)
}

fn mini_token_pill(t: &KumoTokens, label: &str, value: String, dot: rune::Color) -> El {
    row()
        .items_center()
        .gap(6.0)
        .child(rune::el().size(6.0, 6.0).radius(999.0).fill(dot))
        .child(
            text(label)
                .font(ty::CAPTION)
                .color(t.text_subtle)
                .single_line(),
        )
        .child(
            text(value)
                .font(tabular(ty::CAPTION_SEMIBOLD))
                .color(t.text_strong)
                .single_line(),
        )
}

fn table_col_header(label: &str, t: &KumoTokens) -> El {
    text(label)
        .font(ty::CAPTION_SEMIBOLD)
        .color(t.text_subtle)
        .single_line()
}

fn provider_display_name(provider_id: &str) -> String {
    ProviderRegistry::global()
        .get(provider_id)
        .map(|spec| spec.name.clone())
        .unwrap_or_else(|| provider_id.to_string())
}

fn build_model_provider_map(s: &AppState) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for acct in &s.config.providers {
        for model in &acct.models {
            map.entry(model.clone())
                .or_insert_with(|| acct.provider_id.clone());
        }
    }
    for entry in &s.logs {
        map.entry(entry.resolved_model.clone())
            .or_insert_with(|| entry.provider_id.clone());
    }
    map
}

fn infer_provider_from_model(model: &str) -> &'static str {
    let lower = model.to_ascii_lowercase();
    if lower.contains("claude") {
        "anthropic"
    } else if lower.starts_with("gpt-")
        || lower.starts_with("o1")
        || lower.starts_with("o3")
        || lower.starts_with("o4")
    {
        "openai"
    } else if lower.contains("gemini") {
        "gemini"
    } else if lower.contains("deepseek") {
        "deepseek"
    } else if lower.contains("llama") || lower.contains("mixtral") {
        "groq"
    } else if lower.contains("qwen") && lower.contains(':') {
        "ollama-local"
    } else if lower.contains("grok") {
        "xai"
    } else if lower.contains("mistral") || lower.contains("codestral") {
        "mistral"
    } else {
        "openrouter"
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

    #[test]
    fn quotas_group_interleaved_accounts_and_local_limits_by_provider() {
        let mut state = AppState::new();
        let account = |id: &str, provider: &str| ProviderAccountConfig {
            id: id.into(),
            label: "Personal".into(),
            provider_id: provider.into(),
            enabled: true,
            oauth_access_token: Some("demo".into()),
            ..Default::default()
        };
        state.config.providers = vec![
            account("a", "chatgpt"),
            account("b", "mel"),
            account("c", "chatgpt"),
            account("d", "opencode"),
        ];
        state.config.providers[0].quota_rpm = Some(10);
        state.config.providers[1].quota_rpm = Some(20);
        let groups = quota_groups(&state.config.providers);
        assert_eq!(groups.len(), 2);
        assert_eq!(
            groups["chatgpt"]
                .iter()
                .map(|a| a.id.as_str())
                .collect::<Vec<_>>(),
            ["a", "c"]
        );
        assert_eq!(groups["mel"][0].id, "b");
        for dark in [false, true] {
            let mut rt = Runtime::new(
                {
                    let mut sample = AppState::new();
                    sample.config.providers = state.config.providers.clone();
                    sample
                },
                |s: &AppState, cx: &mut Cx<AppState>| {
                    let dark = cx.env().system_dark;
                    quotas(s, kumo_kit(dark), &kumo_tokens(dark))
                },
                (960.0, 900.0),
                Env::new(dark, 2.0),
            );
            rt.frame(0.0);
            assert!(rt.duplicate_keys().is_empty());
            for key in [
                "quota-provider-chatgpt",
                "quota-provider-mel",
                "quota-a",
                "quota-b",
                "quota-c",
                "usage-account-a",
                "usage-account-b",
            ] {
                assert!(rt.find(key).is_some(), "{key}");
            }
            assert!(rt.find("quota-provider-opencode").is_none());
        }
    }

    #[test]
    fn local_quota_requires_an_explicit_positive_limit() {
        let mut a = ProviderAccountConfig {
            enabled: true,
            provider_id: "opencode".into(),
            ..Default::default()
        };
        assert!(!has_local_limit(&a));
        a.quota_rpm = Some(0);
        assert!(!has_local_limit(&a));
        a.quota_tpm = Some(1000);
        assert!(has_local_limit(&a));
        assert!(!crate::quota::supported(&a));
        a.enabled = false;
        assert!(!has_local_limit(&a));
    }

    #[test]
    fn usage_view_renders_seeded_and_empty_states_in_light_and_dark() {
        for dark in [false, true] {
            let seeded = AppState::demo_seeded();
            let mut rt = Runtime::new(
                seeded,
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

            let empty = AppState::new();
            let mut rt_empty = Runtime::new(
                empty,
                |s: &AppState, cx: &mut Cx<AppState>| {
                    let dark = s.is_dark(cx.env().system_dark);
                    let k = kumo_kit(dark);
                    let t = kumo_tokens(dark);
                    let mut layer = Vec::new();
                    let body = view(s, k, &t, &mut layer);
                    rune::el().w_full().h_full().child(body)
                },
                (1280.0, 900.0),
                Env::new(dark, 2.0),
            );
            rt_empty.frame(0.0);
            assert!(rt_empty.duplicate_keys().is_empty());
        }
    }
}
