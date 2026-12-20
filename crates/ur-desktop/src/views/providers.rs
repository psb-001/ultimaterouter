//! 574-Provider Catalog & Account Manager view (`NavPage::Providers`) for Ultimate Router (`ur-desktop`).
//!
//! Renders the full built-in provider ecosystem with Cloudflare Kumo + Emil Kowalski precision:
//! - Page header with live catalog counts (`574 Providers · 5,540+ Models`), `Discover Local`
//!   probe, and `+ Custom Node` modal launcher
//! - Dismissible semantic `Callout` banner displaying the latest account connectivity test outcome
//! - Configured Accounts horizontal strip with provider mark, auth/wire badges, priority/weight
//!   readout, and one-click `Test`, `Edit`, and `Delete` actions
//! - Search bar with clear button + faceted category filter pills (`ProviderFilterCategory::ALL`)
//!   carrying live tabular-numeral counters and instant `tx.instant()` switching
//! - Virtualized 120 FPS provider catalog built on `El::virtual_rows` + `GrowthSpec::default()`
//!   inside a concentric Kumo two-layer tray
//! - Connect / Edit Provider `Dialog` mounted into `&mut layer` with OAuth PKCE / Device-Code
//!   trigger when supported, secure API key input, base URL override, models CSV, and validation

use std::borrow::Cow;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::Duration;

use rune::{Cursor, El, GrowthSpec, ScrollSpec, Shadow, Tx, WakeKey, col, el, row, text};
use rune_kit::{Callout, Dialog, Field, Kit, ScrollBar, TextInput};
use ur_core::{AuthKind, ProviderAccountConfig, ProviderCategory};
use ur_providers::{ProviderRegistry, ProviderSpec};

use crate::components::{
    ButtonSize, StatusTone, empty_state, kumo_ghost_button, kumo_primary_button,
    kumo_secondary_button, layer_card, provider_icon_el, section_header, status_pill,
};
use crate::state::{AccountTestBanner, AppState, BackendCommand, ProviderFilterCategory};
use crate::theme::{KumoTokens, kumo_kit, motion, tabular, ty};

/// Keyed wake token used to clear OAuth URL `"Copied"` confirmation after 2 seconds.
const OAUTH_COPY_WAKE: WakeKey = WakeKey::new(0x0055_5202);

/// Cached total provider & model counts derived from the embedded global catalog.
struct CatalogStats {
    provider_count: usize,
    model_count: usize,
}

fn catalog_stats() -> &'static CatalogStats {
    static STATS: OnceLock<CatalogStats> = OnceLock::new();
    STATS.get_or_init(|| {
        let reg = ProviderRegistry::global();
        let provider_count = reg.len();
        let model_count: usize = reg.all().iter().map(|spec| spec.default_models.len()).sum();
        CatalogStats {
            provider_count,
            model_count,
        }
    })
}

/// Render the Providers Catalog & Account Manager view.
pub fn view(s: &AppState, k: &Kit, t: &KumoTokens, layer: &mut Vec<El>) -> El {
    // Mount Connect / Manage Provider modal into the overlay layer when open.
    mount_provider_dialog(s, k, t, layer);

    let filtered: Rc<Vec<&'static ProviderSpec>> = Rc::new(s.filtered_providers());

    let mut root = col()
        .key("view-providers")
        .w_full()
        .h_full()
        .min_h(0.0)
        .gap(16.0)
        .px(24.0)
        .py(22.0)
        .child(build_header(k, t));

    if let Some(banner) = &s.last_test_result {
        root = root.child(build_test_result_callout(k, t, banner));
    }

    root = root
        .child(build_configured_accounts_strip(s, k, t))
        .child(build_search_and_filters(s, k, t, filtered.len()))
        .child(build_virtual_catalog_tray(s, k, t, filtered));

    root
}

// ── 1. Page Header ─────────────────────────────────────────────────────────────

fn build_header(k: &Kit, t: &KumoTokens) -> El {
    let stats = catalog_stats();
    let subtitle = format!(
        "{} Providers · {} Models · OAuth PKCE/Device logins, API keys, and local discovery.",
        format_usize_commas(stats.provider_count),
        format_usize_commas(stats.model_count),
    );

    let discover_btn = kumo_secondary_button(
        k,
        t,
        "providers-discover-local-btn",
        "Discover Local",
        ButtonSize::Base,
        |st: &mut AppState| {
            st.send_cmd(BackendCommand::DiscoverLocalProviders);
            st.push_toast(
                "Probing local providers",
                Some("Scanning Ollama, LM Studio, vLLM, and environment keys".to_string()),
                StatusTone::Info,
            );
        },
    );

    let custom_btn = kumo_primary_button(
        k,
        t,
        "providers-add-custom-btn",
        "+ Custom Node",
        ButtonSize::Base,
        |st: &mut AppState, tx: &mut Tx| {
            tx.instant();
            st.selected_provider_id = None;
            st.add_provider_modal.open = true;
            st.add_provider_modal.provider_id = "custom-openai".to_string();
            st.add_provider_modal
                .label_edit
                .replace_text("Custom OpenAI-Compatible Node");
            st.add_provider_modal.api_key_edit.clear();
            st.add_provider_modal
                .base_url_edit
                .replace_text("https://api.example.com/v1");
            st.add_provider_modal.models_edit.clear();
            st.add_provider_modal.oauth_url = None;
            st.add_provider_modal.error = None;
        },
    );

    let trailing = row()
        .key("providers-header-actions")
        .items_center()
        .gap(8.0)
        .child(discover_btn)
        .child(custom_btn);

    section_header(k, t, "Providers", &subtitle, Some(trailing))
}

// ── 2. Account Connectivity Test Callout ───────────────────────────────────────

fn build_test_result_callout(k: &Kit, t: &KumoTokens, banner: &AccountTestBanner) -> El {
    let title = format!(
        "{} · {} ({} ms)",
        banner.account_id,
        if banner.ok { "Verified" } else { "Failed" },
        banner.latency_ms
    );

    let callout = if banner.ok {
        Callout::success()
    } else {
        Callout::danger()
    };

    callout
        .title(title)
        .description(banner.message.as_str())
        .trailing(kumo_ghost_button(
            k,
            t,
            "providers-test-callout-dismiss",
            "Dismiss",
            ButtonSize::Sm,
            |st: &mut AppState| {
                st.last_test_result = None;
            },
        ))
        .build(k)
        .key("providers-test-callout")
}

// ── 3. Configured Accounts Strip ───────────────────────────────────────────────

fn build_configured_accounts_strip(s: &AppState, k: &Kit, t: &KumoTokens) -> El {
    let count = s.config.providers.len();
    let count_badge = format!("{count} connected");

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
                    text("Configured Accounts")
                        .font(ty::SECONDARY_SEMIBOLD)
                        .color(t.text_strong)
                        .single_line(),
                )
                .child(status_pill(
                    k,
                    t,
                    &count_badge,
                    if count > 0 {
                        StatusTone::Success
                    } else {
                        StatusTone::Neutral
                    },
                )),
        )
        .child(
            text("Priority & weight order upstream failover")
                .font(ty::CAPTION)
                .color(t.text_subtle)
                .single_line(),
        );

    let body = if s.config.providers.is_empty() {
        row()
            .key("providers-accounts-empty")
            .w_full()
            .items_center()
            .justify_between()
            .gap(12.0)
            .py(4.0)
            .child(
                text("No provider accounts configured yet. Connect any catalog entry below or probe local runtimes.")
                    .font(ty::SECONDARY)
                    .color(t.text_subtle)
                    .wrap()
                    .grow(1.0)
                    .min_w(0.0),
            )
    } else {
        let mut strip = row()
            .key("providers-accounts-strip-row")
            .items_stretch()
            .gap(10.0)
            .pb(4.0);

        for acct in &s.config.providers {
            strip = strip.child(build_account_card(k, t, acct));
        }

        row()
            .key("providers-accounts-scroll")
            .w_full()
            .scroll_x()
            .child(strip)
    };

    layer_card(t, Some(header), body).key("providers-accounts-card")
}

fn build_account_card(k: &Kit, t: &KumoTokens, acct: &ProviderAccountConfig) -> El {
    let spec = ProviderRegistry::global().get(&acct.provider_id);
    let icon_slug = spec
        .map(|sp| sp.icon_slug.as_str())
        .filter(|slug| !slug.is_empty())
        .unwrap_or(acct.provider_id.as_str());

    let auth_label = if acct.oauth_access_token.is_some() {
        "OAuth"
    } else if acct.cookie.is_some() {
        "Cookie"
    } else if acct.api_key.is_some() {
        "API Key"
    } else if let Some(sp) = spec {
        short_auth_label(sp.auth_kind)
    } else {
        "No Auth"
    };

    let wire_label = acct
        .wire_format_override
        .or_else(|| spec.map(|sp| sp.wire_format))
        .map(|w| w.as_str())
        .unwrap_or("openai-chat");

    let acct_id_test = acct.id.clone();
    let acct_label_test = acct.label.clone();
    let acct_for_edit = acct.clone();
    let acct_id_delete = acct.id.clone();
    let acct_label_delete = acct.label.clone();

    col()
        .key(format!("providers-acct-card-{}", acct.id))
        .w(292.0)
        .fill(t.control)
        .radius(k.radius.md)
        .continuous_corners()
        .border(1.0, t.line)
        .padding(12.0)
        .gap(10.0)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    row()
                        .items_center()
                        .gap(9.0)
                        .grow(1.0)
                        .min_w(0.0)
                        .child(provider_icon_el(k, t, icon_slug, &acct.label, 30.0))
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .gap(1.0)
                                .child(
                                    text(&acct.label)
                                        .font(ty::SECONDARY_SEMIBOLD)
                                        .color(t.text_strong)
                                        .truncate(),
                                )
                                .child(
                                    text(&acct.provider_id)
                                        .font(ty::MONO_SM)
                                        .color(t.text_subtle)
                                        .truncate(),
                                ),
                        ),
                )
                .child(status_pill(
                    k,
                    t,
                    if acct.enabled { "Active" } else { "Paused" },
                    if acct.enabled {
                        StatusTone::Success
                    } else {
                        StatusTone::Neutral
                    },
                )),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(6.0)
                .child(
                    row()
                        .items_center()
                        .gap(5.0)
                        .min_w(0.0)
                        .shrink()
                        .child(micro_tag(k, t, auth_label, t.brand_tint, t.brand_text))
                        .child(micro_tag(k, t, wire_label, t.tint, t.text_subtle)),
                )
                .child(
                    text(format!("P{} · W{}", acct.priority, acct.weight))
                        .font(tabular(ty::MONO_SM))
                        .color(t.text_subtle)
                        .single_line(),
                ),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(6.0)
                .pt(6.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], t.hairline)
                .child(
                    text(format!(
                        "{} {}",
                        acct.models.len(),
                        if acct.models.len() == 1 {
                            "model"
                        } else {
                            "models"
                        }
                    ))
                    .font(tabular(ty::CAPTION))
                    .color(t.text_subtle)
                    .single_line(),
                )
                .child(
                    row()
                        .items_center()
                        .gap(4.0)
                        .child(kumo_secondary_button(
                            k,
                            t,
                            format!("providers-acct-test-{}", acct.id),
                            "Test",
                            ButtonSize::Sm,
                            move |st: &mut AppState| {
                                st.send_cmd(BackendCommand::TestAccount(acct_id_test.clone()));
                                st.push_toast(
                                    "Testing provider account",
                                    Some(acct_label_test.clone()),
                                    StatusTone::Info,
                                );
                            },
                        ))
                        .child(kumo_secondary_button(
                            k,
                            t,
                            format!("providers-acct-edit-{}", acct.id),
                            "Edit",
                            ButtonSize::Sm,
                            move |st: &mut AppState, tx: &mut Tx| {
                                tx.instant();
                                st.selected_provider_id = Some(acct_for_edit.id.clone());
                                st.add_provider_modal.open_for_account(&acct_for_edit);
                            },
                        ))
                        .child(kumo_ghost_button(
                            k,
                            t,
                            format!("providers-acct-del-{}", acct.id),
                            "Delete",
                            ButtonSize::Sm,
                            move |st: &mut AppState| {
                                st.config.providers.retain(|a| a.id != acct_id_delete);
                                st.health.retain(|h| h.account_id != acct_id_delete);
                                st.send_cmd(BackendCommand::DeleteAccount(acct_id_delete.clone()));
                                st.push_toast(
                                    "Provider account removed",
                                    Some(acct_label_delete.clone()),
                                    StatusTone::Warning,
                                );
                            },
                        )),
                ),
        )
}

// ── 4. Search & Category Filter Bar ────────────────────────────────────────────

fn build_search_and_filters(s: &AppState, k: &Kit, t: &KumoTokens, shown_count: usize) -> El {
    let stats = catalog_stats();
    let placeholder = format!(
        "Search {} providers or {} models…",
        format_usize_commas(stats.provider_count),
        format_usize_commas(stats.model_count)
    );

    let mut search_builder = TextInput::new(&s.provider_search)
        .label("Search providers or models")
        .placeholder(placeholder)
        .width(None)
        .large()
        .leading_icon(k.glyph.search)
        .leading_icon_size(14.0)
        .on_edit(|st: &mut AppState| &mut st.provider_search);

    if !s.provider_search.text.is_empty() {
        search_builder = search_builder
            .clear_button()
            .clear_button_label("Clear provider search")
            .on_action(|st: &mut AppState, tx: &mut Tx| {
                tx.instant();
                st.provider_search.clear();
            });
    }

    let search_input = search_builder.build(k).key("providers-search-input");

    let count_pill = row()
        .key("providers-match-count")
        .h(32.0)
        .px(10.0)
        .center()
        .radius(k.radius.md)
        .continuous_corners()
        .fill(t.base)
        .border(1.0, t.hairline)
        .child(
            text(format!(
                "{} / {}",
                format_usize_commas(shown_count),
                format_usize_commas(stats.provider_count)
            ))
            .font(tabular(ty::CAPTION_MEDIUM))
            .color(t.text_subtle)
            .single_line(),
        );

    let search_row = row()
        .key("providers-search-row")
        .w_full()
        .items_center()
        .gap(10.0)
        .child(col().grow(1.0).min_w(0.0).child(search_input))
        .child(count_pill);

    let mut pills = row()
        .key("providers-category-pills-row")
        .items_center()
        .gap(6.0)
        .pb(2.0);

    for &cat in ProviderFilterCategory::ALL {
        let active = s.provider_category == cat;
        let count = s.category_count(cat);

        let pill = row()
            .key(format!("providers-cat-{}", cat.label()))
            .role("button")
            .h(28.0)
            .px(10.0)
            .center()
            .gap(6.0)
            .radius(999.0)
            .fill(if active { t.brand_tint } else { t.base })
            .hover_fill(if active { t.brand_tint } else { t.tint })
            .press_fill(t.fill)
            .border(
                1.0,
                if active {
                    t.brand.alpha(if k.dark { 0.45 } else { 0.30 })
                } else {
                    t.hairline
                },
            )
            .cursor(Cursor::Pointer)
            .press_scale(motion::PRESS_SCALE)
            .hover_motion(motion::INSTANT, motion::HOVER_EXIT)
            .press_motion(motion::INSTANT, motion::SNAP)
            .on_press(move |st: &mut AppState, tx: &mut Tx| {
                tx.instant();
                st.provider_category = cat;
            })
            .child(
                text(cat.label())
                    .font(if active {
                        ty::CAPTION_SEMIBOLD
                    } else {
                        ty::CAPTION_MEDIUM
                    })
                    .color(if active { t.brand_text } else { t.text_default })
                    .single_line(),
            )
            .child(
                text(format_usize_commas(count))
                    .font(tabular(ty::CAPTION))
                    .color(if active { t.brand_text } else { t.text_subtle })
                    .single_line(),
            );

        pills = pills.child(pill);
    }

    col()
        .key("providers-filter-bar")
        .w_full()
        .gap(10.0)
        .child(search_row)
        .child(
            row()
                .key("providers-cat-scroll")
                .w_full()
                .scroll_x()
                .child(pills),
        )
}

// ── 5. Virtualized 574-Provider Catalog Tray (120 FPS) ─────────────────────────

fn build_virtual_catalog_tray(
    s: &AppState,
    k: &Kit,
    t: &KumoTokens,
    filtered: Rc<Vec<&'static ProviderSpec>>,
) -> El {
    const OUTER_RADIUS: f32 = 12.0;
    const TRAY_PADDING: f32 = 4.0;
    let inner_radius = motion::concentric_radius(OUTER_RADIUS, TRAY_PADDING);

    let header = row()
        .w_full()
        .items_center()
        .justify_between()
        .px(10.0)
        .pt(5.0)
        .pb(7.0)
        .child(
            row()
                .items_center()
                .gap(8.0)
                .child(
                    text("Provider Catalog")
                        .font(ty::SECONDARY_SEMIBOLD)
                        .color(t.text_strong)
                        .single_line(),
                )
                .child(
                    text(format!("{} matching", format_usize_commas(filtered.len())))
                        .font(tabular(ty::CAPTION))
                        .color(t.text_subtle)
                        .single_line(),
                ),
        )
        .child(
            text("OmniRoute · 9router · CCR unified registry")
                .font(ty::CAPTION)
                .color(t.text_placeholder)
                .single_line(),
        );

    let inner_body = if filtered.is_empty() {
        col()
            .key("providers-catalog-empty-wrap")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .padding(16.0)
            .child(empty_state(
                k,
                t,
                "No providers match this filter",
                "Try clearing the search query or switching back to the All category tab.",
                Some(kumo_secondary_button(
                    k,
                    t,
                    "providers-reset-filters-btn",
                    "Reset Filters",
                    ButtonSize::Sm,
                    |st: &mut AppState, tx: &mut Tx| {
                        tx.instant();
                        st.provider_search.clear();
                        st.provider_category = ProviderFilterCategory::All;
                    },
                )),
            ))
    } else {
        let count = filtered.len();
        let version = catalog_version_hash(s, t.dark);
        let t_copy = *t;
        let filtered_keys = Rc::clone(&filtered);
        let filtered_rows = Rc::clone(&filtered);

        let virtual_list = col()
            .key("providers-virtual-rows")
            .w_full()
            .growth(GrowthSpec::default())
            .virtual_rows(
                count,
                70.0,
                move |_st: &AppState, idx: usize| -> Cow<'_, str> {
                    match filtered_keys.get(idx) {
                        Some(spec) => Cow::Owned(format!("prov-row-{}", spec.id)),
                        None => Cow::Owned(format!("prov-row-idx-{idx}")),
                    }
                },
                move |st: &AppState, idx: usize| -> El {
                    let Some(spec) = filtered_rows.get(idx).copied() else {
                        return el();
                    };
                    let kit = kumo_kit(t_copy.dark);
                    build_catalog_row(st, kit, &t_copy, spec, idx)
                },
            )
            .virtual_rows_version(version);

        col()
            .key("providers-virtual-scroll")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .child(virtual_list)
            .scroll_bar(k)
    };

    let inner = col()
        .key("providers-catalog-inner")
        .w_full()
        .grow(1.0)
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
        .clip_rounded(inner_radius)
        .child(inner_body);

    col()
        .key("providers-catalog-tray")
        .w_full()
        .grow(1.0)
        .min_h(260.0)
        .fill(t.elevated)
        .radius(OUTER_RADIUS)
        .continuous_corners()
        .border(1.0, t.hairline)
        .padding(TRAY_PADDING)
        .child(header)
        .child(inner)
}

fn build_catalog_row(
    s: &AppState,
    k: &Kit,
    t: &KumoTokens,
    spec: &'static ProviderSpec,
    idx: usize,
) -> El {
    let configured = s.is_provider_configured(&spec.id);
    let icon_slug = if spec.icon_slug.is_empty() {
        spec.id.as_str()
    } else {
        spec.icon_slug.as_str()
    };

    let alias_hint = if spec.aliases.is_empty() {
        spec.id.clone()
    } else {
        let preview = spec
            .aliases
            .iter()
            .take(2)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        format!("{} · {preview}", spec.id)
    };

    let mut top_line = row()
        .items_center()
        .gap(8.0)
        .min_w(0.0)
        .child(
            text(&spec.name)
                .font(ty::SECONDARY_SEMIBOLD)
                .color(t.text_strong)
                .single_line(),
        )
        .child(
            text(alias_hint)
                .font(ty::MONO)
                .color(t.text_subtle)
                .truncate(),
        );

    if configured {
        top_line = top_line.child(status_pill(k, t, "Configured", StatusTone::Success));
    }

    let model_count = spec.default_models.len();
    let model_summary = match spec.default_models.first() {
        Some(sample) if model_count > 1 => {
            format!("{model_count} models · {sample}")
        }
        Some(sample) => format!("1 model · {sample}"),
        None => "Dynamic / custom models".to_string(),
    };

    let mut meta_line = row()
        .items_center()
        .gap(6.0)
        .min_w(0.0)
        .child(micro_tag(
            k,
            t,
            category_display_label(spec.category),
            t.tint,
            t.text_subtle,
        ))
        .child(micro_tag(
            k,
            t,
            short_auth_label(spec.auth_kind),
            if spec.oauth.is_some() {
                t.brand_tint
            } else {
                t.tint
            },
            if spec.oauth.is_some() {
                t.brand_text
            } else {
                t.text_subtle
            },
        ));

    if spec.free_tier {
        meta_line = meta_line.child(micro_tag(k, t, "Free Tier", t.success_tint, t.success_text));
    }

    meta_line = meta_line.child(
        text(model_summary)
            .font(tabular(ty::CAPTION))
            .color(t.text_subtle)
            .truncate(),
    );

    let mut source_chips = row().items_center().gap(4.0);
    for src in spec.sources.iter().take(3) {
        source_chips = source_chips.child(micro_tag(
            k,
            t,
            source_badge_label(src),
            t.recessed,
            t.text_subtle,
        ));
    }

    // Capture canonical provider ID (NEVER row index) for safe virtualized click dispatch.
    let provider_id_owned = spec.id.clone();
    let action_btn = if configured {
        kumo_secondary_button(
            k,
            t,
            format!("providers-manage-{}", spec.id),
            "Manage",
            ButtonSize::Sm,
            move |st: &mut AppState, tx: &mut Tx| {
                tx.instant();
                if let Some(existing) = st
                    .accounts_for_provider(&provider_id_owned)
                    .first()
                    .copied()
                    .cloned()
                {
                    st.selected_provider_id = Some(existing.id.clone());
                    st.add_provider_modal.open_for_account(&existing);
                } else if let Some(sp) = ProviderRegistry::global().get(&provider_id_owned) {
                    st.selected_provider_id = Some(sp.id.clone());
                    st.add_provider_modal.open_for_spec(sp);
                }
            },
        )
    } else {
        kumo_primary_button(
            k,
            t,
            format!("providers-connect-{}", spec.id),
            "Connect",
            ButtonSize::Sm,
            move |st: &mut AppState, tx: &mut Tx| {
                tx.instant();
                if let Some(sp) = ProviderRegistry::global().get(&provider_id_owned) {
                    st.selected_provider_id = Some(sp.id.clone());
                    st.add_provider_modal.open_for_spec(sp);
                }
            },
        )
    };

    let mut row_el = row()
        .w_full()
        .min_h(68.0)
        .items_center()
        .justify_between()
        .gap(12.0)
        .px(16.0)
        .py(11.0)
        .hover_fill(t.tint)
        .hover_motion(motion::INSTANT, motion::HOVER_EXIT);

    if idx > 0 {
        row_el = row_el.border_sides([1.0, 0.0, 0.0, 0.0], t.hairline);
    }

    row_el
        .child(
            row()
                .items_center()
                .gap(12.0)
                .grow(1.0)
                .min_w(0.0)
                .child(provider_icon_el(k, t, icon_slug, &spec.name, 34.0))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(4.0)
                        .child(top_line)
                        .child(meta_line),
                ),
        )
        .child(
            row()
                .items_center()
                .gap(10.0)
                .child(source_chips)
                .child(action_btn),
        )
}

fn catalog_version_hash(s: &AppState, dark: bool) -> u64 {
    let mut h = DefaultHasher::new();
    dark.hash(&mut h);
    s.provider_category.hash(&mut h);
    s.provider_search.text.hash(&mut h);
    s.config_revision.hash(&mut h);
    s.config.providers.len().hash(&mut h);
    for acct in &s.config.providers {
        acct.id.hash(&mut h);
        acct.provider_id.hash(&mut h);
        acct.enabled.hash(&mut h);
    }
    h.finish()
}

// ── 6. Connect / Edit Provider Modal (`rune_kit::Dialog`) ──────────────────────

fn mount_provider_dialog(s: &AppState, k: &Kit, t: &KumoTokens, layer: &mut Vec<El>) {
    if !s.add_provider_modal.open {
        return;
    }

    let modal = &s.add_provider_modal;
    let spec = ProviderRegistry::global().get(&modal.provider_id);
    let existing_acct = s
        .selected_provider_id
        .as_deref()
        .and_then(|id| s.config.providers.iter().find(|a| a.id == id));

    let provider_name =
        spec.map(|sp| sp.name.as_str())
            .unwrap_or(if modal.provider_id.trim().is_empty() {
                "Custom Provider"
            } else {
                modal.provider_id.as_str()
            });
    let icon_slug = spec
        .map(|sp| sp.icon_slug.as_str())
        .filter(|slug| !slug.is_empty())
        .unwrap_or(modal.provider_id.as_str());

    let dialog_title = if existing_acct.is_some() {
        format!("Manage {provider_name}")
    } else {
        format!("Connect {provider_name}")
    };

    let dialog_desc = spec
        .map(|sp| sp.description.as_str())
        .filter(|d| !d.trim().is_empty())
        .unwrap_or("Configure API credentials, endpoint override, and model mappings.");

    let wire_str = spec
        .map(|sp| sp.wire_format.as_str())
        .unwrap_or("openai-chat");
    let auth_str = spec
        .map(|sp| short_auth_label(sp.auth_kind))
        .unwrap_or("API Key");

    // Top provider summary plate inside modal body
    let provider_plate = row()
        .key("provider-modal-plate")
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
            row()
                .items_center()
                .gap(10.0)
                .grow(1.0)
                .min_w(0.0)
                .child(provider_icon_el(k, t, icon_slug, provider_name, 36.0))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(provider_name)
                                .font(ty::BODY_SEMIBOLD)
                                .color(t.text_strong)
                                .truncate(),
                        )
                        .child(
                            text(format!("{} · {wire_str}", modal.provider_id))
                                .font(ty::MONO_SM)
                                .color(t.text_subtle)
                                .truncate(),
                        ),
                ),
        )
        .child(micro_tag(k, t, auth_str, t.brand_tint, t.brand_text));

    let mut body = col()
        .key("provider-modal-body")
        .w_full()
        .gap(14.0)
        .child(provider_plate);

    // Validation error banner
    if let Some(err) = modal.error.as_deref().filter(|e| !e.trim().is_empty()) {
        body = body.child(
            Callout::danger()
                .role("alert")
                .title("Unable to save provider")
                .description(err)
                .build(k)
                .key("provider-modal-error"),
        );
    }

    // OAuth PKCE / Device-Code login panel when supported by the provider spec
    if let Some(sp) = spec
        && sp.oauth.is_some()
    {
        let oauth_provider_id = sp.id.clone();
        let oauth_provider_name = sp.name.clone();
        let flow_label = if sp.supports_device_code() && !sp.supports_oauth_pkce() {
            "Start Device-Code Login"
        } else {
            "Sign in with OAuth PKCE"
        };

        let mut oauth_panel = col()
            .key("provider-modal-oauth-panel")
            .w_full()
            .gap(8.0)
            .padding(12.0)
            .radius(k.radius.md)
            .continuous_corners()
            .fill(t.brand_tint)
            .border(1.0, t.brand.alpha(if k.dark { 0.35 } else { 0.22 }))
            .child(
                row()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(10.0)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(
                                text("Native OAuth 2.0 Supported")
                                    .font(ty::SECONDARY_SEMIBOLD)
                                    .color(t.brand_text)
                                    .single_line(),
                            )
                            .child(
                                text("Authenticate securely via browser without pasting a static API key.")
                                    .font(ty::CAPTION)
                                    .color(t.text_subtle)
                                    .wrap(),
                            ),
                    )
                    .child(kumo_secondary_button(
                        k,
                        t,
                        "provider-modal-oauth-btn",
                        flow_label,
                        ButtonSize::Sm,
                        move |st: &mut AppState| {
                            st.send_cmd(BackendCommand::StartOAuth(oauth_provider_id.clone()));
                            st.push_toast(
                                "OAuth flow initiated",
                                Some(format!("Opening authorization for {oauth_provider_name}")),
                                StatusTone::Info,
                            );
                        },
                    )),
            );

        if let Some(url) = modal.oauth_url.as_deref() {
            let url_owned = url.to_string();
            let copied = s.is_copied("provider-modal-oauth-url");
            oauth_panel = oauth_panel.child(
                row()
                    .key("provider-modal-oauth-url-row")
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .px(8.0)
                    .py(6.0)
                    .radius(k.radius.sm)
                    .fill(t.base)
                    .border(1.0, t.hairline)
                    .child(
                        text(url)
                            .font(ty::MONO_SM)
                            .color(t.text_link)
                            .truncate()
                            .grow(1.0)
                            .min_w(0.0),
                    )
                    .child(kumo_ghost_button(
                        k,
                        t,
                        "provider-modal-copy-oauth",
                        if copied { "Copied" } else { "Copy URL" },
                        ButtonSize::Sm,
                        move |st: &mut AppState, tx: &mut Tx| {
                            tx.copy(url_owned.clone());
                            st.mark_copied("provider-modal-oauth-url");
                            tx.wake_after_key(OAUTH_COPY_WAKE, Duration::from_secs(2));
                        },
                    )),
            );
        }

        body = body.child(oauth_panel);
    }

    // Form fields
    let label_field = Field::new()
        .label("Account Label")
        .suffix("Friendly name shown in health checks, logs, and failover traces.")
        .control(
            TextInput::new(&modal.label_edit)
                .label("Account Label")
                .placeholder("e.g. Anthropic Production")
                .width(None)
                .on_edit(|st: &mut AppState| &mut st.add_provider_modal.label_edit)
                .build(k)
                .key("provider-modal-label-input"),
        )
        .build(k)
        .key("provider-modal-label-field");

    let key_placeholder = match spec.map(|sp| sp.auth_kind) {
        Some(AuthKind::NoAuth) => "Optional for local runtimes",
        Some(AuthKind::WebCookie) => "Paste session cookie or token…",
        _ => "sk-… (encrypted at rest with AES-256-GCM)",
    };

    let api_key_field = Field::new()
        .label("API Key / Credential")
        .suffix("Stored encrypted in SQLite via AES-256-GCM; supports $ENV_VAR interpolation.")
        .control(
            TextInput::new(&modal.api_key_edit)
                .label("API Key")
                .placeholder(key_placeholder)
                .width(None)
                .secure()
                .on_edit(|st: &mut AppState| &mut st.add_provider_modal.api_key_edit)
                .build(k)
                .key("provider-modal-key-input"),
        )
        .build(k)
        .key("provider-modal-key-field");

    let base_url_field = Field::new()
        .label("Base URL Override")
        .suffix("Leave at provider default unless routing through a proxy or custom endpoint.")
        .control(
            TextInput::new(&modal.base_url_edit)
                .label("Base URL Override")
                .placeholder("https://api.provider.com/v1")
                .width(None)
                .on_edit(|st: &mut AppState| &mut st.add_provider_modal.base_url_edit)
                .build(k)
                .key("provider-modal-url-input"),
        )
        .build(k)
        .key("provider-modal-url-field");

    let models_field = Field::new()
        .label("Models (comma-separated)")
        .suffix("Advertised models available for scenario rules and combo chains.")
        .control(
            TextInput::new(&modal.models_edit)
                .label("Models")
                .placeholder("claude-sonnet-4-6, claude-opus-4-6, claude-haiku-4-5")
                .width(None)
                .on_edit(|st: &mut AppState| &mut st.add_provider_modal.models_edit)
                .build(k)
                .key("provider-modal-models-input"),
        )
        .build(k)
        .key("provider-modal-models-field");

    body = body
        .child(label_field)
        .child(api_key_field)
        .child(base_url_field)
        .child(models_field);

    let footer = row()
        .key("provider-modal-footer")
        .w_full()
        .items_center()
        .justify_end()
        .gap(8.0)
        .child(kumo_secondary_button(
            k,
            t,
            "provider-modal-cancel-btn",
            "Cancel",
            ButtonSize::Base,
            |st: &mut AppState| {
                st.add_provider_modal.close();
            },
        ))
        .child(kumo_primary_button(
            k,
            t,
            "provider-modal-save-btn",
            if existing_acct.is_some() {
                "Save Changes"
            } else {
                "Connect Account"
            },
            ButtonSize::Base,
            |st: &mut AppState| {
                let existing_id = st
                    .selected_provider_id
                    .as_deref()
                    .filter(|id| st.config.providers.iter().any(|a| a.id == *id))
                    .map(str::to_string);

                match st
                    .add_provider_modal
                    .to_account_config(existing_id.as_deref())
                {
                    Ok(mut acct) => {
                        if let Some(prev) = st
                            .config
                            .providers
                            .iter()
                            .find(|a| a.id == acct.id)
                            .cloned()
                        {
                            acct.enabled = prev.enabled;
                            acct.priority = prev.priority;
                            acct.weight = prev.weight;
                            acct.quota_rpm = prev.quota_rpm;
                            acct.quota_tpm = prev.quota_tpm;
                            acct.daily_budget_usd = prev.daily_budget_usd;
                            acct.extra_headers = prev.extra_headers;
                            acct.oauth_access_token = prev.oauth_access_token;
                            acct.oauth_refresh_token = prev.oauth_refresh_token;
                            acct.oauth_expires_at = prev.oauth_expires_at;
                        }

                        if let Some(slot) = st.config.providers.iter_mut().find(|a| a.id == acct.id)
                        {
                            *slot = acct.clone();
                        } else {
                            st.config.providers.push(acct.clone());
                        }

                        let label = acct.label.clone();
                        st.send_cmd(BackendCommand::UpsertAccount(acct));
                        st.add_provider_modal.close();
                        st.push_toast("Provider account saved", Some(label), StatusTone::Success);
                    }
                    Err(msg) => {
                        st.add_provider_modal.error = Some(msg);
                    }
                }
            },
        ));

    Dialog::new("provider-connect-dialog", dialog_title)
        .description(dialog_desc)
        .open(true)
        .width(540.0)
        .fit()
        .body_padded(true)
        .body_scrollable(true)
        .on_close(|st: &mut AppState| {
            st.add_provider_modal.close();
        })
        .child(body)
        .footer(footer)
        .build(k, layer);
}

// ── Compact Badge & Formatting Helpers ─────────────────────────────────────────

fn micro_tag(k: &Kit, _t: &KumoTokens, label: &str, bg: rune::Color, fg: rune::Color) -> El {
    row()
        .h(20.0)
        .px(6.0)
        .center()
        .radius(k.radius.xs)
        .fill(bg)
        .child(text(label).font(ty::CAPTION_MEDIUM).color(fg).single_line())
}

fn category_display_label(cat: ProviderCategory) -> &'static str {
    match cat {
        ProviderCategory::OAuth => "OAuth",
        ProviderCategory::Free => "Free",
        ProviderCategory::FreeTier => "Free Tier",
        ProviderCategory::ApiKey => "API Key",
        ProviderCategory::WebCookie => "Web Cookie",
        ProviderCategory::Local => "Local",
        ProviderCategory::Search => "Search",
        ProviderCategory::Audio => "Audio",
        ProviderCategory::Image => "Image",
        ProviderCategory::Video => "Video",
        ProviderCategory::Embedding => "Embedding",
        ProviderCategory::CloudAgent => "Cloud Agent",
        ProviderCategory::UpstreamProxy => "Proxy",
        ProviderCategory::Custom => "Custom",
        ProviderCategory::System => "System",
    }
}

fn short_auth_label(auth: AuthKind) -> &'static str {
    match auth {
        AuthKind::ApiKey | AuthKind::Bearer | AuthKind::XApiKey => "API Key",
        AuthKind::OAuthPkce => "OAuth PKCE",
        AuthKind::OAuthDeviceCode => "Device Code",
        AuthKind::WebCookie => "Web Cookie",
        AuthKind::AwsSigV4 => "AWS SigV4",
        AuthKind::GoogleAdc => "Google ADC",
        AuthKind::NoAuth => "No Auth",
        AuthKind::CustomHeader => "Header Auth",
    }
}

fn source_badge_label(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "omniroute" | "omni-route" => "OmniRoute",
        "9router" | "ninerouter" => "9router",
        "ccr" | "claude-code-router" => "CCR",
        _ => "Catalog",
    }
}

fn format_usize_commas(n: usize) -> String {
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

    fn render_providers_root(s: &AppState, _cx: &mut Cx<AppState>) -> El {
        let dark = s.is_dark(false);
        let k = kumo_kit(dark);
        let t = kumo_tokens(dark);
        let mut layer = Vec::new();
        let root = view(s, k, &t, &mut layer);
        if layer.is_empty() {
            root
        } else {
            col()
                .key("providers-root-with-layer")
                .w_full()
                .h_full()
                .child(root)
                .children(layer)
        }
    }

    #[test]
    fn providers_catalog_renders_virtual_rows_in_light_and_dark() {
        for dark in [false, true] {
            let mut state = AppState::demo_seeded();
            state.theme_override = Some(dark);
            let mut rt = Runtime::new(
                state,
                render_providers_root,
                (1280.0, 900.0),
                Env::new(dark, 2.0),
            );
            rt.frame(0.0);

            assert!(
                rt.duplicate_keys().is_empty(),
                "providers had duplicate keys (dark={dark}): {:?}",
                rt.duplicate_keys()
            );
            assert!(rt.find("view-providers").is_some());
            assert!(rt.find("providers-catalog-tray").is_some());
            assert!(rt.find("providers-virtual-rows").is_some());
            assert!(rt.find("providers-test-callout").is_some());
        }
    }

    #[test]
    fn providers_category_filter_and_modal_save_flow() {
        let mut state = AppState::demo_seeded();
        let oauth_spec = ProviderRegistry::global()
            .all()
            .iter()
            .find(|sp| sp.oauth.is_some())
            .expect("catalog should contain at least one OAuth provider");
        state.add_provider_modal.open_for_spec(oauth_spec);
        state.add_provider_modal.oauth_url = Some("https://auth.example.com/device".to_string());
        state.add_provider_modal.error = Some("Sample validation warning".to_string());

        let mut rt = Runtime::new(
            state,
            render_providers_root,
            (1280.0, 900.0),
            Env::new(true, 1.0),
        );
        rt.frame(0.0);

        assert!(rt.duplicate_keys().is_empty());
        assert!(rt.find("provider-modal-oauth-panel").is_some());
        assert!(rt.find("provider-modal-error").is_some());
        assert!(rt.find("provider-modal-save-btn").is_some());

        let before = rt.state.config.providers.len();
        rt.click("provider-modal-save-btn");
        assert!(!rt.state.add_provider_modal.open);
        assert_eq!(rt.state.config.providers.len(), before + 1);
    }

    #[test]
    fn providers_empty_search_renders_empty_state_and_resets() {
        let mut state = AppState::new();
        state
            .provider_search
            .replace_text("zz_nonexistent_provider_99999");

        let mut rt = Runtime::new(
            state,
            render_providers_root,
            (1280.0, 820.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);

        assert!(rt.duplicate_keys().is_empty());
        assert!(rt.find("providers-reset-filters-btn").is_some());
        rt.click("providers-reset-filters-btn");
        assert!(rt.state.provider_search.text.is_empty());
        assert_eq!(rt.state.provider_category, ProviderFilterCategory::All);
    }
}
