//! Provider search, account management, and connection setup.

use std::borrow::Cow;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::time::Duration;

use rune::{Cursor, El, GrowthSpec, ScrollSpec, Shadow, Tx, WakeKey, col, el, row, text};
use rune_kit::{Callout, Dialog, Field, Kit, ScrollBar, TextInput};
use ur_core::{AuthKind, ProviderAccountConfig};
use ur_providers::{OAuthLoginFlow, ProviderRegistry, ProviderSpec};

use crate::components::{
    ButtonSize, StatusTone, empty_state, kumo_ghost_button, kumo_primary_button,
    kumo_secondary_button, layer_card, provider_icon_el, section_header, status_pill,
};
use crate::state::{AccountTestBanner, AppState, BackendCommand, ProviderFilterCategory};
use crate::theme::{KumoTokens, kumo_kit, motion, tabular, ty};

/// Keyed wake token used to clear OAuth URL `"Copied"` confirmation after 2 seconds.
const OAUTH_COPY_WAKE: WakeKey = WakeKey::new(0x0055_5202);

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

    if !s.config.providers.is_empty() {
        root = root.child(build_configured_accounts_strip(s, k, t));
    }
    root = root
        .child(build_search_and_filters(s, k, t))
        .child(build_virtual_catalog_tray(s, k, t, filtered));

    root
}

// ── 1. Page Header ─────────────────────────────────────────────────────────────

fn build_header(k: &Kit, t: &KumoTokens) -> El {
    let discover_btn = kumo_secondary_button(
        k,
        t,
        "providers-discover-local-btn",
        "Discover local",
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
        "Add custom provider",
        ButtonSize::Base,
        |st: &mut AppState, tx: &mut Tx| {
            tx.instant();
            st.selected_provider_id = None;
            st.add_provider_modal = Default::default();
            st.add_provider_modal.open = true;
            st.add_provider_modal.advanced = true;
            st.add_provider_modal.provider_id = "custom-openai".to_string();
            st.add_provider_modal
                .label_edit
                .replace_text("Custom provider");
        },
    );

    let trailing = row()
        .key("providers-header-actions")
        .items_center()
        .gap(8.0)
        .child(discover_btn)
        .child(custom_btn);

    section_header(k, t, "Providers", "", Some(trailing))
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
    let header = text("Connected accounts")
        .font(ty::SECONDARY_SEMIBOLD)
        .color(t.text_strong);
    let mut strip = row()
        .key("providers-accounts-strip-row")
        .items_stretch()
        .gap(10.0)
        .pb(4.0);
    for account in &s.config.providers {
        strip = strip.child(build_account_card(k, t, account));
    }
    let body = row()
        .key("providers-accounts-scroll")
        .w_full()
        .scroll_x()
        .child(strip);
    layer_card(t, Some(header), body).key("providers-accounts-card")
}

fn build_account_card(k: &Kit, t: &KumoTokens, acct: &ProviderAccountConfig) -> El {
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
                        .child(provider_icon_el(k, t, &acct.provider_id, &acct.label, 30.0))
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .gap(2.0)
                                .child(
                                    text(&acct.label)
                                        .font(ty::SECONDARY_SEMIBOLD)
                                        .color(t.text_strong)
                                        .truncate(),
                                )
                                .child(
                                    text(crate::quota::reference(acct))
                                        .font(ty::CAPTION)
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
                .justify_end()
                .gap(6.0)
                .pt(6.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], t.hairline)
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

fn build_search_and_filters(s: &AppState, k: &Kit, t: &KumoTokens) -> El {
    let mut search_builder = TextInput::new(&s.provider_search)
        .label("Search providers or models")
        .placeholder("Search providers or models")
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

    let mut pills = row()
        .key("providers-category-pills-row")
        .items_center()
        .gap(6.0)
        .pb(2.0);

    for &cat in ProviderFilterCategory::ALL {
        let active = s.provider_category == cat;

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
            );

        pills = pills.child(pill);
    }

    col()
        .key("providers-filter-bar")
        .w_full()
        .gap(10.0)
        .child(search_input)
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
    let top_line = text(&spec.name)
        .font(ty::SECONDARY_SEMIBOLD)
        .color(t.text_strong)
        .truncate();
    let meta_line = text(short_auth_label(spec.auth_kind))
        .font(ty::CAPTION)
        .color(t.text_subtle);
    // Capture canonical provider ID (NEVER row index) for safe virtualized click dispatch.
    let provider_id_owned = spec.id.clone();
    let action_btn = if configured {
        kumo_secondary_button(
            k,
            t,
            format!("providers-manage-{}", spec.id),
            "Add account",
            ButtonSize::Sm,
            move |st: &mut AppState, tx: &mut Tx| {
                tx.instant();
                let index = st.accounts_for_provider(&provider_id_owned).len() + 1;
                st.selected_provider_id = None;
                st.add_provider_modal.open_for_spec(spec);
                let mut index = index;
                while st
                    .config
                    .providers
                    .iter()
                    .any(|a| a.label == format!("{} {index}", spec.name))
                {
                    index += 1;
                }
                st.add_provider_modal
                    .label_edit
                    .replace_text(format!("{} {index}", spec.name));
                st.add_provider_modal.advanced = true;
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
                    st.selected_provider_id = None;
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
                .child(provider_icon_el(k, t, &spec.id, &spec.name, 34.0))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(4.0)
                        .child(top_line)
                        .child(meta_line),
                ),
        )
        .child(action_btn)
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
    let dialog_title = if existing_acct.is_some() {
        format!("Manage {provider_name}")
    } else {
        format!("Connect {provider_name}")
    };

    let mut body = col().key("provider-modal-body").w_full().gap(14.0);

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

    if let Some(flow) = spec.and_then(OAuthLoginFlow::for_provider) {
        let mut panel = col().key("provider-modal-oauth-panel").w_full().gap(8.0);
        if modal.oauth_pending() || modal.oauth_url.is_some() {
            panel = panel.child(
                text(if modal.oauth_code.is_some() {
                    "Enter this code on the provider’s sign-in page."
                } else {
                    "Finish signing in with your browser."
                })
                .font(ty::SECONDARY)
                .color(t.text_subtle)
                .wrap(),
            );
            if let Some(code) = &modal.oauth_code {
                let code_to_copy = code.clone();
                panel = panel.child(
                    row()
                        .items_center()
                        .gap(8.0)
                        .child(text(code).font(ty::MONO).color(t.text_strong))
                        .child(kumo_secondary_button(
                            k,
                            t,
                            "provider-oauth-copy-code",
                            if s.is_copied("provider-oauth-copy-code") {
                                "Copied"
                            } else {
                                "Copy code"
                            },
                            ButtonSize::Sm,
                            move |st: &mut AppState, tx: &mut Tx| {
                                tx.copy(code_to_copy.clone());
                                st.mark_copied("provider-oauth-copy-code");
                                tx.wake_after_key(OAUTH_COPY_WAKE, Duration::from_secs(2));
                            },
                        )),
                );
            }
            if let Some(url) = &modal.oauth_url {
                let url = url.clone();
                panel = panel.child(row().child(kumo_ghost_button(
                    k,
                    t,
                    "provider-open-oauth",
                    "Open sign-in page",
                    ButtonSize::Sm,
                    move |_st: &mut AppState, tx: &mut Tx| {
                        let _ = tx.open_url(&url);
                    },
                )));
            }
        } else {
            panel = panel.child(row().child(kumo_secondary_button(
                k,
                t,
                "provider-modal-oauth-btn",
                if existing_acct.is_some() {
                    "Reconnect account"
                } else if modal.provider_id == "mel" {
                    "Sign in with Mel"
                } else if matches!(modal.provider_id.as_str(), "chatgpt" | "codex") {
                    "Sign in with ChatGPT"
                } else if flow == OAuthLoginFlow::DeviceCode {
                    "Sign in with a device code"
                } else {
                    "Sign in with browser"
                },
                ButtonSize::Sm,
                |st: &mut AppState| {
                    if let Some(cmd) = st.add_provider_modal.oauth_command() {
                        st.send_cmd(cmd);
                    }
                },
            )));
        }
        body = body.child(panel);
    } else if spec.is_some_and(|sp| sp.oauth.is_some()) {
        body = body.child(
            text(if modal.provider_id == "gitlab-duo" {
                "GitLab OAuth: register a public app with http://127.0.0.1:8085/callback, set UR_GITLAB_OAUTH_CLIENT_ID and restart."
            } else {
                "OAuth unavailable: this provider needs a dedicated sign-in integration."
            })
                .font(ty::SECONDARY)
                .color(t.text_subtle)
                .wrap(),
        );
    }

    // Form fields
    let label_field = Field::new()
        .label("Account Label")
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
        _ if modal.provider_id == "mel" => "Optional — use Sign in with Mel above",
        Some(AuthKind::NoAuth) => "Optional for local runtimes",
        Some(AuthKind::WebCookie) => "Paste session cookie or token…",
        _ => "Enter API key",
    };

    let api_key_field = Field::new()
        .label(if modal.provider_id == "mel" {
            "Mel session token · requests may spend credits"
        } else {
            "API Key / Credential"
        })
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
        .suffix("Leave blank to allow any model on this provider.")
        .control(
            TextInput::new(&modal.models_edit)
                .label("Models")
                .placeholder("model-one, model-two")
                .width(None)
                .on_edit(|st: &mut AppState| &mut st.add_provider_modal.models_edit)
                .build(k)
                .key("provider-modal-models-input"),
        )
        .build(k)
        .key("provider-modal-models-field");

    let effort = modal
        .effort
        .as_deref()
        .or_else(|| existing_acct.and_then(|a| s.account_efforts.get(&a.id).map(String::as_str)))
        .unwrap_or("default");
    body = body
        .child(api_key_field)
        .child(crate::components::effort_control(
            k,
            t,
            "connection-effort",
            effort,
            |st, level| st.add_provider_modal.effort = Some(level.into()),
        ));
    if modal.provider_id != "custom-openai" {
        body = body.child(row().child(kumo_ghost_button(
            k,
            t,
            "provider-advanced",
            if modal.advanced {
                "Hide advanced settings"
            } else {
                "Advanced settings"
            },
            ButtonSize::Sm,
            |st: &mut AppState| st.add_provider_modal.advanced = !st.add_provider_modal.advanced,
        )));
    }
    if modal.advanced || modal.provider_id == "custom-openai" {
        body = body
            .child(label_field)
            .child(base_url_field)
            .child(models_field);
    }

    let footer =
        row()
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
                if modal.saving {
                    "Saving…"
                } else if existing_acct.is_some() {
                    "Save changes"
                } else {
                    "Connect"
                },
                ButtonSize::Base,
                |st: &mut AppState| {
                    if st.add_provider_modal.saving || st.add_provider_modal.oauth_pending() {
                        return;
                    }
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
                                acct.cookie = prev.cookie;
                                acct.wire_format_override = prev.wire_format_override;
                                acct.custom_transformers = prev.custom_transformers;
                            }

                            if st.cmd_tx.as_ref().is_some_and(|tx| {
                                tx.send(BackendCommand::UpsertAccount(acct)).is_ok()
                            }) {
                                st.add_provider_modal.saving = true;
                                st.add_provider_modal.error = None;
                            } else {
                                st.add_provider_modal.error =
                                    Some("Provider setup is unavailable.".into());
                            }
                        }
                        Err(msg) => {
                            st.add_provider_modal.error = Some(msg);
                        }
                    }
                },
            ));

    Dialog::new("provider-connect-dialog", dialog_title)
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
    fn adding_a_second_chatgpt_account_does_not_edit_the_first() {
        let mut state = AppState::demo_seeded();
        state.config.providers = vec![ProviderAccountConfig {
            id: "first".into(),
            provider_id: "chatgpt".into(),
            label: "Personal".into(),
            ..Default::default()
        }];
        state.provider_search.replace_text("chatgpt");
        state.selected_provider_id = Some("first".into());
        let mut rt = Runtime::new(
            state,
            render_providers_root,
            (1280.0, 900.0),
            Env::new(false, 2.0),
        );
        rt.frame(0.0);
        rt.click("providers-manage-chatgpt");
        rt.frame(0.0);
        assert!(rt.state.selected_provider_id.is_none());
        assert_eq!(rt.state.add_provider_modal.label_edit.text, "ChatGPT 2");
        assert!(rt.find("provider-modal-oauth-btn").is_some());
        assert_eq!(rt.state.config.providers[0].label, "Personal");
    }

    #[test]
    fn providers_category_filter_and_modal_save_flow() {
        let mut state = AppState::demo_seeded();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        state.cmd_tx = Some(tx);
        let oauth_spec = ProviderRegistry::global()
            .all()
            .iter()
            .find(|sp| OAuthLoginFlow::for_provider(sp).is_some())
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
        assert!(rt.state.add_provider_modal.saving);
        assert_eq!(rt.state.config.providers.len(), before);
        let BackendCommand::UpsertAccount(account) = rx.try_recv().unwrap() else {
            panic!("provider save did not send an account");
        };
        assert!(account.models.is_empty());
    }

    #[test]
    fn workbuddy_offer_starts_browser_sign_in() {
        let mut state = AppState::demo_seeded();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        state.cmd_tx = Some(tx);
        state
            .add_provider_modal
            .open_for_spec(ProviderRegistry::global().get("workbuddy").unwrap());
        let mut rt = Runtime::new(
            state,
            render_providers_root,
            (1280.0, 900.0),
            Env::new(true, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("provider-modal-oauth-btn").is_some());
        rt.click("provider-modal-oauth-btn");
        assert!(
            matches!(rx.try_recv().unwrap(), BackendCommand::StartOAuth { provider_id, .. } if provider_id == "workbuddy")
        );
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
