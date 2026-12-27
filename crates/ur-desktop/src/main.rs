//! Ultimate Router (`ur-desktop`) — Flagship Rune Native GPU Desktop Studio.
//!
//! Assembles the complete Cloudflare Kumo + Emil Kowalski native desktop application:
//! - `rune::prewarm_gpu()` warm GPU startup as line 1 of `main()`
//! - Native macOS `WindowTitlebar` clearing traffic lights with sidebar toggle, brand mark,
//!   active breadcrumb, `⌘K` Command Palette trigger, live Gateway pill, and appearance switcher
//! - Collapsible Kumo Sidebar (`248px` expanded / `58px` icon rail) across 4 sections & 10 views
//!   with instant `0ms` page switching (`tx.instant()`), live tabular badges, and endpoint card
//! - Zero-animation `⌘K` Command Palette (Raycast / 100+-per-day rule) with fuzzy search over
//!   all 10 views, gateway actions, presets, and providers + `↑`/`↓`/`Enter`/`Escape` navigation
//! - Embedded live `ur-gateway` Tokio runtime bridge started exclusively inside `App::on_ready`
//!   so headless `--snap` scenes render Frame 1 instantaneously with zero disk or network I/O
//! - All 11 deterministic headless verification scenes in Dark & Light modes with `strict_keys(true)`

mod bridge;
mod components;
#[cfg(target_os = "macos")]
mod menu_bar;
mod model_probe;
mod quota;
use ur_gateway::oauth;
mod state;
mod theme;
mod views;

use std::time::Duration;

use rune::{
    App, AppSpec, Color, ColorScheme, Current, Cursor, Curve, Cx, El, Icon, Key, KeyEvent,
    ScrollSpec, Shadow, Titlebar, Transition, Tx, TxHandler, col, el, icon, row, text,
};
use rune_kit::{Keybind, Kit, TextInput, Toast, ToastRegion, shell::WindowTitlebar};
use rune_theme_opencode::icons as ui_icons;
use tokio::sync::mpsc::{self, UnboundedReceiver};
use ur_providers::ProviderRegistry;

use crate::components::{StatusTone, brand_mark, nav_item};
use crate::state::{AppState, BackendCommand, NavPage, PaletteAction, PaletteActionKind};
use crate::theme::{FAMILIES, FONTS, KumoTokens, kumo_kit, kumo_tokens, motion, tabular, ty};

/// Default desktop window size (wide studio canvas).
const DEFAULT_WINDOW_SIZE: (f32, f32) = (1360.0, 860.0);

/// Minimum desktop window size preserving split-pane ergonomics.
const MIN_WINDOW_SIZE: (f32, f32) = (1024.0, 680.0);

/// Custom macOS / desktop titlebar band height in logical points.
const TITLEBAR_HEIGHT: f32 = 44.0;

/// Sidebar width when expanded (points).
const SIDEBAR_EXPANDED_W: f32 = 248.0;

/// Sidebar icon-rail width when collapsed (points).
const SIDEBAR_COLLAPSED_W: f32 = 58.0;

/// Named deterministic scene entry for Rune's `--snap` / `--scene` headless CLI and tests.
type SceneEntry = (&'static str, fn(&mut AppState));

/// Named deterministic scenes exposed to Rune's `--snap` / `--scene` headless CLI and tests.
const SCENES: &[SceneEntry] = &[
    ("default", scene_overview),
    ("overview", scene_overview),
    ("providers", scene_providers),
    ("routing", scene_routing),
    ("combos", scene_combos),
    ("agents", scene_agents),
    ("fusion", scene_fusion),
    ("logs", scene_logs),
    ("usage", scene_usage),
    ("quotas", scene_quotas),
    ("keys", scene_keys),
    ("settings", scene_settings),
    ("palette", scene_palette),
];

/// Extended palette action supporting both `state::PaletteActionKind` and shell-level commands.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ShellPaletteAction {
    Core(PaletteActionKind),
    ImportCcrConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ShellPaletteItem {
    id: String,
    title: String,
    subtitle: String,
    category: &'static str,
    shortcut: Option<&'static str>,
    action: ShellPaletteAction,
}

fn main() {
    rune::prewarm_gpu();
    init_tracing();

    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel::<BackendCommand>();
    let app = build_app(Some(cmd_tx), Some(cmd_rx));
    app.run();
}

fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,wgpu=warn,naga=warn"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .try_init();
}

/// Construct the configured Rune [`App`] shared by both the live desktop executable and
/// in-process headless verification tests.
fn build_app(
    cmd_tx: Option<mpsc::UnboundedSender<BackendCommand>>,
    cmd_rx: Option<UnboundedReceiver<BackendCommand>>,
) -> App<AppState> {
    let spec = AppSpec {
        min_size: Some(MIN_WINDOW_SIZE),
        scenes: SCENES,
        fonts: FONTS,
        families: FAMILIES,
        poll: Some(poll_state),
        on_key: Some(handle_global_key),
        ..AppSpec::new("Ultimate Router", DEFAULT_WINDOW_SIZE, AppState::new, view)
    };

    let app = if let Some(tx) = cmd_tx {
        App::new_with(spec, move || {
            let mut state = AppState::new();
            state.cmd_tx = Some(tx);
            state
        })
    } else {
        App::new(spec)
    };

    let app = app
        .titlebar(Titlebar::new(TITLEBAR_HEIGHT))
        .color_scheme(ColorScheme::System)
        .strict_keys(true)
        .on_key_capture(handle_key_capture);

    if let Some(rx) = cmd_rx {
        let handle = app.handle();
        let mut rx_slot = Some(rx);
        #[cfg(target_os = "macos")]
        let (app, mut menu_bar) = if rune::is_headless() {
            (app, None)
        } else {
            match menu_bar::MenuBar::new(handle.clone()) {
                Ok(menu_bar) => (app.keep_running(), Some(menu_bar)),
                Err(err) => {
                    tracing::warn!(%err, "macOS menu bar item unavailable");
                    (app, None)
                }
            }
        };
        app.on_ready(move |_win| {
            if let Some(receiver) = rx_slot.take() {
                bridge::spawn_backend_bridge(
                    handle.clone(),
                    receiver,
                    #[cfg(target_os = "macos")]
                    menu_bar.take(),
                );
            }
        })
    } else {
        app
    }
}

// ── Headless Verification Scenes (11 Studio Screens + `default` Alias) ─────────

fn scene_overview(s: &mut AppState) {
    *s = AppState::demo_seeded();
    s.page = NavPage::Overview;
}

fn scene_providers(s: &mut AppState) {
    *s = AppState::demo_seeded();
    s.page = NavPage::Providers;
}

fn scene_routing(s: &mut AppState) {
    *s = AppState::demo_seeded();
    s.page = NavPage::Routing;
}

fn scene_combos(s: &mut AppState) {
    *s = AppState::demo_seeded();
    s.page = NavPage::Combos;
}

fn scene_agents(s: &mut AppState) {
    *s = AppState::demo_seeded();
    s.page = NavPage::Agents;
    s.select_agent("opencode");
    if let Some(row) = s.agents.iter_mut().find(|a| a.spec.id == "opencode") {
        row.models = vec![
            "openai/gpt-5.4(high)".into(),
            "anthropic/claude-sonnet-4-5".into(),
        ];
    }
    s.model_changes
        .entry("opencode".into())
        .or_default()
        .added
        .push("openai/gpt-5-mini".into());
}

fn scene_fusion(s: &mut AppState) {
    *s = AppState::demo_seeded();
    s.page = NavPage::Fusion;
}

fn scene_logs(s: &mut AppState) {
    *s = AppState::demo_seeded();
    s.page = NavPage::Logs;
}

fn scene_quotas(s: &mut AppState) {
    scene_usage(s);
    s.config.providers[0].provider_id = "chatgpt".into();
    s.config.providers[0].label = "ChatGPT Personal".into();
    s.config.providers[0].oauth_access_token = Some("demo-only".into());
    s.config.providers[0].base_url_override = None;
    s.account_quotas.insert(
        s.config.providers[0].id.clone(),
        "5h: 76% left · resets Fri 18:00  /  Week: 42% left · resets Sun 09:00 · checked 15:30"
            .into(),
    );
    s.page = NavPage::Quotas;
}

fn scene_usage(s: &mut AppState) {
    *s = AppState::demo_seeded();
    s.page = NavPage::Usage;
}

fn scene_keys(s: &mut AppState) {
    *s = AppState::demo_seeded();
    s.page = NavPage::KeysMcp;
}

fn scene_settings(s: &mut AppState) {
    *s = AppState::demo_seeded();
    s.page = NavPage::Settings;
}

fn scene_palette(s: &mut AppState) {
    *s = AppState::demo_seeded();
    s.page = NavPage::Overview;
    s.command_palette_open = true;
    s.palette_query.clear();
    s.palette_selected = 0;
}

// ── Frame Clock Poll & Toast Expiration ────────────────────────────────────────

fn poll_state(s: &mut AppState, now_secs: f64, tx: &mut Tx) -> bool {
    s.now_secs = now_secs;

    let before_toasts = s.toasts.len();
    let before_copied = s.copied_key.is_some();
    s.prune_expired_toasts();
    let changed = s.toasts.len() != before_toasts || s.copied_key.is_some() != before_copied;

    // Schedule the exact next wakeup for any still-pending toast or copy confirmation so the
    // app stays completely quiet (0% CPU) whenever nothing is expiring.
    let mut next_deadline: Option<f64> = None;
    for toast in &s.toasts {
        if toast.expires_at_secs > now_secs {
            next_deadline = Some(match next_deadline {
                Some(cur) => cur.min(toast.expires_at_secs),
                None => toast.expires_at_secs,
            });
        }
    }
    if s.copied_key.is_some() && s.copied_until_secs > now_secs {
        next_deadline = Some(match next_deadline {
            Some(cur) => cur.min(s.copied_until_secs),
            None => s.copied_until_secs,
        });
    }

    if let Some(deadline) = next_deadline {
        let wait_secs = (deadline - now_secs).max(0.05);
        tx.wake_after(Duration::from_secs_f64(wait_secs));
    }

    changed
}

// ── Global Keyboard Shortcuts & Capture Dispatch ───────────────────────────────

fn handle_key_capture(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    // 1. `⌘K` toggles the instant 0ms Command Palette from anywhere (even inside focused inputs).
    if ev.is_command('k') {
        toggle_command_palette(s, tx);
        return true;
    }

    // 2. `⌘1`..`⌘9`, `⌘0` jump instantaneously to any of the 10 studio views.
    if let Key::Command(ch) = ev.key
        && !ev.mods.shift
        && !ev.mods.alt
        && let Some(target_page) = NavPage::from_shortcut_key(ch)
    {
        tx.instant();
        s.command_palette_open = false;
        s.open_dropdown = None;
        s.page = target_page;
        return true;
    }

    // 3. `⌘\` toggles collapsible sidebar rail.
    if ev.is_command('\\') {
        tx.instant();
        s.sidebar_collapsed = !s.sidebar_collapsed;
        return true;
    }

    // 4. `⌘R` refreshes live gateway telemetry.
    if ev.is_command('r') && !ev.mods.shift {
        s.send_cmd(BackendCommand::RefreshAll);
        return true;
    }

    // 5. `⌘⇧D` toggles Light / Dark theme appearance.
    if ev.is_command('d') && ev.mods.shift {
        tx.instant();
        toggle_light_dark_theme(s, tx);
        return true;
    }

    // 6. Command Palette keyboard navigation (`↑`, `↓`, `Enter`, `Escape`).
    if s.command_palette_open {
        match ev.key {
            Key::Escape => {
                tx.instant();
                s.command_palette_open = false;
                return true;
            }
            Key::Down => {
                let items = build_palette_items(s);
                if !items.is_empty() {
                    tx.instant();
                    s.palette_selected = (s.palette_selected + 1) % items.len();
                }
                return true;
            }
            Key::Up => {
                let items = build_palette_items(s);
                if !items.is_empty() {
                    tx.instant();
                    s.palette_selected = if s.palette_selected == 0 {
                        items.len() - 1
                    } else {
                        s.palette_selected - 1
                    };
                }
                return true;
            }
            Key::Enter => {
                let items = build_palette_items(s);
                if !items.is_empty() {
                    let idx = s.palette_selected.min(items.len() - 1);
                    let action = items[idx].action.clone();
                    execute_palette_action(s, &action, tx);
                } else {
                    tx.instant();
                    s.command_palette_open = false;
                }
                return true;
            }
            Key::Text(_) | Key::Backspace | Key::Delete => {
                s.palette_selected = 0;
                return false;
            }
            _ => return false,
        }
    }

    // 7. `Escape` dismisses active dropdowns or open modals.
    if ev.key == Key::Escape {
        if s.open_dropdown.take().is_some() {
            tx.instant();
            return true;
        }
        if s.add_provider_modal.open {
            tx.instant();
            s.add_provider_modal.close();
            return true;
        }
        if s.combo_modal.open {
            tx.instant();
            s.combo_modal.close();
            return true;
        }
        if s.create_key_modal.open {
            tx.instant();
            s.create_key_modal.close();
            return true;
        }
    }

    false
}

/// Fallback key handler on `AppSpec::on_key` (invoked only if capture did not consume the key).
fn handle_global_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    handle_key_capture(s, ev, tx)
}

fn toggle_command_palette(s: &mut AppState, tx: &mut Tx) {
    tx.instant();
    s.command_palette_open = !s.command_palette_open;
    if s.command_palette_open {
        s.palette_query.clear();
        s.palette_selected = 0;
        s.open_dropdown = None;
        tx.focus_when_shown("palette-search-input", false);
    }
}

fn cycle_theme_override(s: &mut AppState, tx: &mut Tx) {
    let next = match s.theme_override {
        None => Some(false),       // System -> Light
        Some(false) => Some(true), // Light  -> Dark
        Some(true) => None,        // Dark   -> System
    };
    s.theme_override = next;
    apply_color_scheme(next, tx);
}

fn toggle_light_dark_theme(s: &mut AppState, tx: &mut Tx) {
    let next = match s.theme_override {
        Some(true) => Some(false),
        Some(false) | None => Some(true),
    };
    s.theme_override = next;
    apply_color_scheme(next, tx);
}

fn apply_color_scheme(theme_override: Option<bool>, tx: &mut Tx) {
    let scheme = match theme_override {
        None => ColorScheme::System,
        Some(false) => ColorScheme::Light,
        Some(true) => ColorScheme::Dark,
    };
    tx.set_color_scheme(scheme);
}

// ── Root Desktop View ──────────────────────────────────────────────────────────

fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let dark = s.is_dark(cx.system_dark());
    let k = kumo_kit(dark);
    let t = kumo_tokens(dark);

    let mut layer: Vec<El> = Vec::new();

    // 1. Native macOS / Desktop WindowTitlebar
    let titlebar = build_titlebar(s, cx, k, &t);

    // 2. Collapsible Kumo Sidebar + Active View Host
    let sidebar = build_sidebar(s, k, &t);

    let active_viewport = col()
        .key("ur-main-viewport")
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .h_full()
        .fill(t.canvas)
        .mount_whole()
        .child(views::render_active_page(s, k, &t, &mut layer));

    let workspace = row()
        .key("ur-workspace")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .child(sidebar)
        .child(active_viewport);

    let body = col()
        .key("ur-shell-root")
        .w_full()
        .h_full()
        .fill(t.canvas)
        .child(titlebar)
        .child(workspace);

    // 3. Instant 0ms `⌘K` Command Palette Overlay
    if s.command_palette_open {
        layer.push(build_command_palette(s, k, &t));
    }

    // 4. Floating Bottom-Right Kumo Toast Stack
    if !s.toasts.is_empty() {
        layer.push(build_toast_region(s, k, &t));
    }

    rune_kit::root(body, layer)
}

// ── 1. Native WindowTitlebar ───────────────────────────────────────────────────

fn build_titlebar(s: &AppState, cx: &Cx<AppState>, k: &Kit, t: &KumoTokens) -> El {
    let sidebar_icon = if s.sidebar_collapsed {
        &ui_icons::SIDEBAR
    } else {
        &ui_icons::SIDEBAR_ACTIVE
    };

    let sidebar_toggle = row()
        .key("titlebar-sidebar-toggle")
        .role("button")
        .label(if s.sidebar_collapsed {
            "Expand sidebar"
        } else {
            "Collapse sidebar"
        })
        .size(28.0, 28.0)
        .center()
        .radius(k.radius.sm)
        .continuous_corners()
        .fill(Color::TRANSPARENT)
        .hover_fill(t.tint)
        .press_fill(t.fill)
        .press_scale(motion::PRESS_SCALE)
        .hover_motion(
            motion::INSTANT,
            Curve::Tween {
                duration: 0.16,
                easing: motion::EASE_DRAWER,
            },
        )
        .press_motion(motion::INSTANT, motion::SNAP)
        .cursor(Cursor::Pointer)
        .focus_ring(2.0, 2.0, t.brand)
        .on_press(|st: &mut AppState, tx: &mut Tx| {
            tx.instant();
            st.sidebar_collapsed = !st.sidebar_collapsed;
        })
        .child(icon(sidebar_icon, 15.0).color(t.text_subtle));

    let breadcrumb = row()
        .key("titlebar-breadcrumb")
        .items_center()
        .gap(8.0)
        .pl(4.0)
        .child(brand_mark(k, t, false))
        .child(
            text("/")
                .font(ty::SECONDARY)
                .color(t.text_placeholder)
                .single_line(),
        )
        .child(
            text(s.page.title())
                .font(ty::SECONDARY_MEDIUM)
                .color(t.text_default)
                .single_line(),
        );

    let palette_trigger = row()
        .key("titlebar-palette-btn")
        .role("button")
        .label("Open command palette")
        .h(28.0)
        .px(10.0)
        .items_center()
        .gap(8.0)
        .radius(k.radius.md)
        .continuous_corners()
        .fill(t.control)
        .hover_fill(t.tint)
        .press_fill(t.fill)
        .border(1.0, t.line)
        .press_scale(motion::PRESS_SCALE)
        .hover_motion(motion::INSTANT, motion::HOVER_EXIT)
        .press_motion(motion::INSTANT, motion::SNAP)
        .cursor(Cursor::Pointer)
        .focus_ring(2.0, 2.0, t.brand)
        .on_press(|st: &mut AppState, tx: &mut Tx| {
            toggle_command_palette(st, tx);
        })
        .child(icon(&ui_icons::MAGNIFYING_GLASS, 13.0).color(t.text_subtle))
        .child(
            text("Search or jump...")
                .font(ty::CAPTION)
                .color(t.text_placeholder)
                .single_line(),
        )
        .child(Keybind::new(&["⌘", "K"]).build(k));

    let gw_tone = if s.gateway_running {
        StatusTone::Success
    } else {
        StatusTone::Neutral
    };
    let gw_label = if s.gateway_running {
        format!("Online :{}", s.gateway_port)
    } else {
        "Stopped".to_string()
    };
    let gw_dot_color = gw_tone.accent(t);
    let gw_ring_alpha = if k.dark { 0.28 } else { 0.18 };

    let gateway_pill = row()
        .key("titlebar-gateway-pill")
        .role("button")
        .label(format!("Gateway status {gw_label}"))
        .h(28.0)
        .px(10.0)
        .items_center()
        .gap(6.0)
        .radius(999.0)
        .fill(gw_tone.tint(t))
        .hover_fill(gw_tone.accent(t).alpha(if k.dark { 0.22 } else { 0.14 }))
        .border(1.0, gw_dot_color.alpha(gw_ring_alpha))
        .press_scale(motion::PRESS_SCALE)
        .hover_motion(motion::INSTANT, motion::MICRO_TWEEN)
        .press_motion(motion::INSTANT, motion::SNAP)
        .cursor(Cursor::Pointer)
        .focus_ring(2.0, 2.0, t.brand)
        .on_press(|st: &mut AppState| {
            let next = !st.gateway_running;
            st.send_cmd(BackendCommand::ToggleGateway(next));
            st.push_toast(
                if next {
                    "Starting embedded gateway"
                } else {
                    "Stopping embedded gateway"
                },
                Some(st.gateway_base_url()),
                StatusTone::Info,
            );
        })
        .child(el().size(6.0, 6.0).radius(999.0).fill(gw_dot_color))
        .child(
            text(gw_label)
                .font(tabular(ty::CAPTION_MEDIUM))
                .color(gw_tone.text(t))
                .single_line(),
        );

    let theme_mode_label = match s.theme_override {
        None => "System",
        Some(false) => "Light",
        Some(true) => "Dark",
    };

    let theme_btn = row()
        .key("titlebar-theme-btn")
        .role("button")
        .label(format!("Switch appearance (current: {theme_mode_label})"))
        .h(28.0)
        .px(8.0)
        .items_center()
        .gap(5.0)
        .radius(k.radius.sm)
        .continuous_corners()
        .fill(Color::TRANSPARENT)
        .hover_fill(t.tint)
        .press_fill(t.fill)
        .press_scale(motion::PRESS_SCALE)
        .hover_motion(
            motion::INSTANT,
            Curve::Tween {
                duration: 0.14,
                easing: motion::EASE_IN_OUT,
            },
        )
        .press_motion(motion::INSTANT, motion::SNAP)
        .cursor(Cursor::Pointer)
        .focus_ring(2.0, 2.0, t.brand)
        .on_press(|st: &mut AppState, tx: &mut Tx| {
            tx.instant();
            cycle_theme_override(st, tx);
        })
        .child(icon(&ui_icons::APPEARANCE, 14.0).color(t.text_subtle))
        .child(
            text(theme_mode_label)
                .font(ty::CAPTION_MEDIUM)
                .color(t.text_subtle)
                .single_line(),
        );

    let bar = WindowTitlebar::from_insets(cx.chrome_insets())
        .key("ur-window-titlebar")
        .height(TITLEBAR_HEIGHT)
        .fill(t.elevated)
        .leading(sidebar_toggle)
        .leading(breadcrumb)
        .trailing(palette_trigger)
        .trailing(gateway_pill)
        .trailing(theme_btn)
        .build(k);

    col()
        .key("ur-titlebar-wrap")
        .w_full()
        .border_sides([0.0, 0.0, 1.0, 0.0], t.hairline)
        .child(bar)
}

// ── 2. Collapsible Kumo Sidebar ────────────────────────────────────────────────

fn page_icon(page: NavPage) -> &'static Icon {
    match page {
        NavPage::Overview => &ui_icons::STATUS,
        NavPage::Providers => &ui_icons::PROVIDERS,
        NavPage::Routing => &ui_icons::FORK,
        NavPage::Combos => &ui_icons::CUBE,
        NavPage::Agents => &ui_icons::TERMINAL,
        NavPage::Fusion => &ui_icons::BRAIN,
        NavPage::Logs => &ui_icons::BULLET_LIST,
        NavPage::Usage => &ui_icons::WINDOW_ANALYTICS,
        NavPage::Quotas => &rune::Icon {
            name: "quota-gauge",
            view: 16.0,
            body: r#"<path d="M2 12a6.5 6.5 0 1 1 12 0M8 10l3-4M4 13h8" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#,
        },
        NavPage::KeysMcp => &ui_icons::MCP,
        NavPage::Settings => &ui_icons::SETTINGS_GEAR,
    }
}

fn page_badge(s: &AppState, page: NavPage) -> Option<String> {
    match page {
        NavPage::Providers => Some(ProviderRegistry::global().len().to_string()),
        NavPage::Combos => {
            let count = s.config.combos.len();
            (count > 0).then(|| count.to_string())
        }
        NavPage::Agents => {
            let count = s.agents.len();
            (count > 0).then(|| count.to_string())
        }
        NavPage::Logs => {
            let errors = s
                .logs
                .iter()
                .filter(|entry| entry.status_code == 0 || entry.status_code >= 400)
                .count();
            (errors > 0).then(|| errors.to_string())
        }
        _ => None,
    }
}

fn build_sidebar(s: &AppState, k: &Kit, t: &KumoTokens) -> El {
    let collapsed = s.sidebar_collapsed;
    let width = if collapsed {
        SIDEBAR_COLLAPSED_W
    } else {
        SIDEBAR_EXPANDED_W
    };

    let mut sections_col = col()
        .key("sidebar-nav-sections")
        .w_full()
        .gap(if collapsed { 10.0 } else { 14.0 });

    for &section_name in NavPage::SECTIONS {
        let mut group = col()
            .key(format!(
                "sidebar-section-{}",
                section_name.to_ascii_lowercase()
            ))
            .w_full()
            .gap(2.0);

        if !collapsed {
            group = group.child(
                row().w_full().px(10.0).pb(4.0).child(
                    text(section_name.to_ascii_uppercase())
                        .font(ty::CAPTION_SEMIBOLD)
                        .color(t.text_placeholder)
                        .single_line(),
                ),
            );
        }

        for &page in NavPage::in_section(section_name) {
            let active = s.page == page;
            let badge = page_badge(s, page);
            let nav_key = format!("nav-{}", page.id());

            let item_el = if collapsed {
                build_collapsed_nav_rail_item(k, t, nav_key, page, active, badge.as_deref())
            } else {
                nav_item(
                    k,
                    t,
                    nav_key,
                    page.title(),
                    Some(page_icon(page)),
                    active,
                    badge.as_deref(),
                    move |st: &mut AppState| {
                        st.page = page;
                        st.open_dropdown = None;
                    },
                )
            };

            group = group.child(item_el);
        }

        sections_col = sections_col.child(group);
    }

    let scroll_nav = col()
        .key("sidebar-nav-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .px(if collapsed { 9.0 } else { 12.0 })
        .py(12.0)
        .child(sections_col);

    let footer = build_sidebar_footer(s, k, t, collapsed);

    col()
        .key("ur-sidebar")
        .role("navigation")
        .label("Primary navigation")
        .w(width)
        .h_full()
        .fill(t.elevated)
        .border_sides([0.0, 1.0, 0.0, 0.0], t.hairline)
        .child(scroll_nav)
        .child(footer)
}

fn build_collapsed_nav_rail_item(
    k: &Kit,
    t: &KumoTokens,
    key: String,
    page: NavPage,
    active: bool,
    badge: Option<&str>,
) -> El {
    let bg = if active { t.tint } else { Color::TRANSPARENT };
    let ic_color = if active { t.brand } else { t.text_subtle };
    let label = match badge {
        Some(b) => format!("{} ({b})", page.title()),
        None => page.title().to_string(),
    };

    let mut btn = row()
        .key(key)
        .role("button")
        .label(label)
        .size(40.0, 36.0)
        .center()
        .radius(k.radius.md)
        .continuous_corners()
        .fill(bg)
        .hover_fill(t.tint)
        .press_fill(t.fill)
        .hover_motion(motion::INSTANT, motion::HOVER_EXIT)
        .press_motion(motion::INSTANT, motion::SNAP)
        .cursor(Cursor::Pointer)
        .focus_ring(2.0, 2.0, t.brand)
        .on_press(TxHandler::any(|tx| {
            tx.instant();
        }))
        .chain_on_press(move |st: &mut AppState| {
            st.page = page;
            st.open_dropdown = None;
        })
        .child(icon(page_icon(page), 16.0).color(ic_color));

    if active {
        btn = btn.current(Current::Page);
    }

    if page == NavPage::Logs && badge.is_some() {
        btn = btn.child(
            el().pin(None, Some(6.0), Some(7.0), None)
                .size(6.0, 6.0)
                .radius(999.0)
                .fill(t.danger),
        );
    }

    btn
}

fn build_sidebar_footer(s: &AppState, k: &Kit, t: &KumoTokens, collapsed: bool) -> El {
    let dot_color = if s.gateway_running {
        t.success
    } else {
        t.text_placeholder
    };

    if collapsed {
        return row()
            .key("sidebar-endpoint-card")
            .w_full()
            .py(12.0)
            .center()
            .border_sides([1.0, 0.0, 0.0, 0.0], t.hairline)
            .child(
                row()
                    .key("sidebar-endpoint-dot-btn")
                    .role("button")
                    .label(format!("Gateway endpoint {}", s.gateway_base_url()))
                    .size(34.0, 34.0)
                    .center()
                    .radius(k.radius.md)
                    .continuous_corners()
                    .fill(t.base)
                    .border(1.0, t.line)
                    .cursor(Cursor::Pointer)
                    .on_press(|st: &mut AppState, tx: &mut Tx| {
                        tx.instant();
                        st.page = NavPage::Overview;
                    })
                    .child(el().size(8.0, 8.0).radius(999.0).fill(dot_color)),
            );
    }

    let endpoint = s.gateway_base_url();
    let endpoint_copy = endpoint.clone();

    col()
        .key("sidebar-endpoint-card")
        .w_full()
        .px(12.0)
        .py(12.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.hairline)
        .child(
            col()
                .key("sidebar-endpoint-pill")
                .role("button")
                .label(format!("Copy gateway endpoint {endpoint}"))
                .w_full()
                .px(10.0)
                .py(9.0)
                .gap(5.0)
                .radius(k.radius.md)
                .continuous_corners()
                .fill(t.base)
                .hover_fill(t.tint)
                .border(1.0, t.line)
                .hover_motion(motion::INSTANT, motion::HOVER_EXIT)
                .cursor(Cursor::Pointer)
                .on_press(move |st: &mut AppState, tx: &mut Tx| {
                    tx.copy(&endpoint_copy);
                    st.mark_copied("sidebar-endpoint");
                    st.push_toast(
                        "Endpoint copied",
                        Some(endpoint_copy.clone()),
                        StatusTone::Success,
                    );
                })
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(6.0)
                        .child(
                            row()
                                .items_center()
                                .gap(6.0)
                                .child(el().size(6.0, 6.0).radius(999.0).fill(dot_color))
                                .child(
                                    text(if s.gateway_running {
                                        "Gateway Live"
                                    } else {
                                        "Gateway Offline"
                                    })
                                    .font(ty::CAPTION_MEDIUM)
                                    .color(t.text_default)
                                    .single_line(),
                                ),
                        )
                        .child(
                            text(if s.is_copied("sidebar-endpoint") {
                                "Copied"
                            } else {
                                "Copy"
                            })
                            .font(ty::CAPTION)
                            .color(if s.is_copied("sidebar-endpoint") {
                                t.success_text
                            } else {
                                t.text_placeholder
                            })
                            .single_line(),
                        ),
                )
                .child(
                    text(endpoint)
                        .font(tabular(ty::MONO_SM))
                        .color(t.text_subtle)
                        .single_line()
                        .truncate(),
                )
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .pt(2.0)
                        .child(
                            text(s.live_rps.get().as_ref())
                                .live_text(&s.live_rps)
                                .font(tabular(ty::CAPTION))
                                .color(t.text_placeholder)
                                .single_line(),
                        )
                        .child(
                            text(s.live_tps.get().as_ref())
                                .live_text(&s.live_tps)
                                .font(tabular(ty::CAPTION))
                                .color(t.text_placeholder)
                                .single_line(),
                        ),
                ),
        )
}

// ── 3. Instant 0ms `⌘K` Command Palette ────────────────────────────────────────

fn build_palette_items(s: &AppState) -> Vec<ShellPaletteItem> {
    let q = s.palette_query.text.trim().to_ascii_lowercase();
    let mut items: Vec<ShellPaletteItem> = s
        .command_palette_items()
        .into_iter()
        .map(|item: PaletteAction| ShellPaletteItem {
            id: item.id,
            title: item.title,
            subtitle: item.subtitle,
            category: item.category,
            shortcut: item.shortcut,
            action: ShellPaletteAction::Core(item.kind),
        })
        .collect();

    // Ensure Import CCR Config is always searchable as a first-class shell action.
    let ccr_item = ShellPaletteItem {
        id: "act:import-ccr".to_string(),
        title: "Import Claude Code Router (CCR) Config".to_string(),
        subtitle: "Migrate providers and scenarios from ~/.claude-code-router/config.json"
            .to_string(),
        category: "Actions",
        shortcut: None,
        action: ShellPaletteAction::ImportCcrConfig,
    };
    let ccr_matches = q.is_empty()
        || ccr_item.title.to_ascii_lowercase().contains(&q)
        || ccr_item.subtitle.to_ascii_lowercase().contains(&q)
        || "ccr".contains(&q);
    if ccr_matches {
        let insert_idx = items
            .iter()
            .position(|it| it.category == "Presets")
            .unwrap_or(items.len());
        items.insert(insert_idx, ccr_item);
    }

    // When query is empty, also surface top flagship providers for one-keystroke setup.
    if q.is_empty() {
        let featured = ["anthropic", "openai", "gemini", "deepseek", "openrouter"];
        let reg = ProviderRegistry::global();
        for pid in featured {
            if let Some(spec) = reg.get(pid) {
                items.push(ShellPaletteItem {
                    id: format!("featured-provider:{}", spec.id),
                    title: format!("Configure {}", spec.name),
                    subtitle: format!("{} · {}", spec.id, spec.wire_format.as_str()),
                    category: "Providers",
                    shortcut: None,
                    action: ShellPaletteAction::Core(PaletteActionKind::OpenAddProvider(
                        spec.id.clone(),
                    )),
                });
            }
        }
    }

    items.truncate(16);
    items
}

fn execute_palette_action(s: &mut AppState, action: &ShellPaletteAction, tx: &mut Tx) {
    tx.instant();
    s.command_palette_open = false;
    s.open_dropdown = None;

    match action {
        ShellPaletteAction::ImportCcrConfig => {
            let path = s.ccr_import_path.text.trim().to_string();
            let arg = (!path.is_empty()).then_some(path);
            s.page = NavPage::Settings;
            s.send_cmd(BackendCommand::ImportCcrConfig(arg));
            s.push_toast(
                "Importing CCR configuration",
                Some("Parsing ~/.claude-code-router/config.json".to_string()),
                StatusTone::Info,
            );
        }
        ShellPaletteAction::Core(kind) => match kind {
            PaletteActionKind::Navigate(page) => {
                s.page = *page;
            }
            PaletteActionKind::ToggleGateway => {
                let next = !s.gateway_running;
                s.send_cmd(BackendCommand::ToggleGateway(next));
                s.push_toast(
                    if next {
                        "Starting embedded gateway"
                    } else {
                        "Stopping embedded gateway"
                    },
                    Some(s.gateway_base_url()),
                    StatusTone::Info,
                );
            }
            PaletteActionKind::ToggleTheme => {
                toggle_light_dark_theme(s, tx);
            }
            PaletteActionKind::RefreshAll => {
                s.send_cmd(BackendCommand::RefreshAll);
            }
            PaletteActionKind::DiscoverLocalProviders => {
                s.page = NavPage::Providers;
                s.send_cmd(BackendCommand::DiscoverLocalProviders);
                s.push_toast(
                    "Probing local providers",
                    Some("Scanning Ollama, LM Studio, vLLM, and environment keys".to_string()),
                    StatusTone::Info,
                );
            }
            PaletteActionKind::OpenAddProvider(provider_id) => {
                s.page = NavPage::Providers;
                s.selected_provider_id = Some(provider_id.clone());
                if let Some(spec) = ProviderRegistry::global().get(provider_id) {
                    s.add_provider_modal.open_for_spec(spec);
                }
            }
            PaletteActionKind::OpenNewCombo => {
                s.page = NavPage::Combos;
                s.combo_modal.open_new();
            }
            PaletteActionKind::OpenNewApiKey => {
                s.page = NavPage::KeysMcp;
                s.create_key_modal.open_new();
            }
            PaletteActionKind::ApplyPreset(preset_id) => {
                s.page = NavPage::Routing;
                s.send_cmd(BackendCommand::ApplyPreset(preset_id.clone()));
            }
            PaletteActionKind::SelectAgent(agent_id) => {
                s.page = NavPage::Agents;
                s.select_agent(agent_id);
            }
        },
    }
}

fn build_command_palette(s: &AppState, k: &Kit, t: &KumoTokens) -> El {
    let items = build_palette_items(s);
    let selected_idx = if items.is_empty() {
        0
    } else {
        s.palette_selected.min(items.len() - 1)
    };

    let search_input = TextInput::new(&s.palette_query)
        .label("Command palette search")
        .placeholder("Jump to page, run action, configure provider, or apply preset...")
        .width(None)
        .large()
        .leading_icon(&ui_icons::MAGNIFYING_GLASS)
        .leading_icon_size(14.0)
        .on_edit(|st: &mut AppState| &mut st.palette_query)
        .build(k)
        .key("palette-search-input");

    let header = row()
        .key("palette-header")
        .w_full()
        .items_center()
        .gap(10.0)
        .px(14.0)
        .py(12.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.hairline)
        .child(col().grow(1.0).min_w(0.0).child(search_input))
        .child(Keybind::new(&["Esc"]).build(k));

    let mut list_col = col().key("palette-results-list").w_full().gap(2.0);
    if items.is_empty() {
        list_col = list_col.child(
            row().key("palette-empty").w_full().py(28.0).center().child(
                text("No matching commands, views, or providers")
                    .font(ty::SECONDARY)
                    .color(t.text_subtle),
            ),
        );
    } else {
        for (idx, item) in items.iter().enumerate() {
            let is_selected = idx == selected_idx;
            let action_clone = item.action.clone();
            let row_bg = if is_selected {
                t.brand_tint
            } else {
                Color::TRANSPARENT
            };
            let title_color = if is_selected {
                t.text_strong
            } else {
                t.text_default
            };

            let mut row_el = row()
                .key(format!("palette-item-{}", item.id))
                .role("button")
                .label(&item.title)
                .w_full()
                .px(12.0)
                .py(9.0)
                .items_center()
                .justify_between()
                .gap(12.0)
                .radius(k.radius.md)
                .continuous_corners()
                .fill(row_bg)
                .hover_fill(if is_selected { t.brand_tint } else { t.tint })
                .hover_motion(motion::INSTANT, motion::INSTANT)
                .cursor(Cursor::Pointer)
                .on_press(move |st: &mut AppState, tx: &mut Tx| {
                    execute_palette_action(st, &action_clone, tx);
                })
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(&item.title)
                                .font(if is_selected {
                                    ty::SECONDARY_SEMIBOLD
                                } else {
                                    ty::SECONDARY_MEDIUM
                                })
                                .color(title_color)
                                .single_line()
                                .truncate(),
                        )
                        .child(
                            text(&item.subtitle)
                                .font(ty::CAPTION)
                                .color(t.text_subtle)
                                .single_line()
                                .truncate(),
                        ),
                );

            let mut trailing = row().items_center().gap(8.0);
            trailing = trailing.child(
                row()
                    .h(20.0)
                    .px(7.0)
                    .center()
                    .radius(999.0)
                    .fill(if is_selected { t.base } else { t.tint })
                    .border(1.0, t.hairline)
                    .child(
                        text(item.category)
                            .font(ty::CAPTION_MEDIUM)
                            .color(if is_selected {
                                t.brand_text
                            } else {
                                t.text_subtle
                            })
                            .single_line(),
                    ),
            );

            if let Some(shortcut) = item.shortcut {
                let parts: Vec<String> = shortcut.chars().map(|c| c.to_string()).collect();
                trailing = trailing.child(Keybind::new(&parts).build(k));
            }

            row_el = row_el.child(trailing);
            list_col = list_col.child(row_el);
        }
    }

    let results_scroll = col()
        .key("palette-results-scroll")
        .w_full()
        .max_h(360.0)
        .scroll(ScrollSpec::default())
        .padding(8.0)
        .child(list_col);

    let footer = row()
        .key("palette-footer")
        .w_full()
        .items_center()
        .justify_between()
        .px(14.0)
        .py(9.0)
        .fill(t.elevated)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.hairline)
        .child(
            text("↑↓ Navigate  ·  ↵ Run  ·  Esc Close")
                .font(ty::CAPTION)
                .color(t.text_placeholder)
                .single_line(),
        )
        .child(
            text(format!("{} commands", items.len()))
                .font(tabular(ty::CAPTION_MEDIUM))
                .color(t.text_subtle)
                .single_line(),
        );

    // Zero enter/exit animation (`Transition::none()`) per Emil Kowalski's 100+-per-day Raycast rule.
    let card = col()
        .key("palette-dialog")
        .role("dialog")
        .label("Command palette")
        .w(580.0)
        .fill(t.base)
        .radius(k.radius.lg)
        .continuous_corners()
        .border(1.0, t.line)
        .clip_rounded(k.radius.lg)
        .box_shadow(Shadow {
            y: 12.0,
            blur: 32.0,
            color: t.shadow_drop,
            ..Shadow::default()
        })
        .transition(Transition::none())
        .on_press(|_st: &mut AppState| {
            // Absorb clicks inside the palette card so scrim dismissal does not trigger.
        })
        .child(header)
        .child(results_scroll)
        .child(footer);

    let scrim_color = if t.dark {
        Color::BLACK.alpha(0.56)
    } else {
        Color::BLACK.alpha(0.28)
    };

    col()
        .key("palette-scrim")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(scrim_color)
        .items_center()
        .pt(88.0)
        .transition(Transition::none())
        .on_press(|st: &mut AppState, tx: &mut Tx| {
            tx.instant();
            st.command_palette_open = false;
        })
        .child(card)
}

// ── 4. Floating Toast Stack ────────────────────────────────────────────────────

fn build_toast_region(s: &AppState, k: &Kit, t: &KumoTokens) -> El {
    let mut region = ToastRegion::new()
        .pin(None, None, Some(20.0), Some(20.0))
        .gap(10.0);

    for toast in &s.toasts {
        let toast_id = toast.id;
        let dot = el().size(8.0, 8.0).radius(999.0).fill(toast.tone.accent(t));

        let role = if toast.tone == StatusTone::Danger {
            "alert"
        } else {
            "status"
        };

        let mut builder = Toast::new(format!("toast-{toast_id}"), &toast.title)
            .lead(dot)
            .role(role)
            .on_close(move |st: &mut AppState| {
                st.dismiss_toast(toast_id);
            });

        if let Some(desc) = &toast.description {
            builder = builder.description(desc);
        }

        region = region.toast(builder.build(k));
    }

    region.build(k)
}

// ── Comprehensive In-Process Headless Runtime Tests ────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Mods, Runtime};

    fn headless_for_scene(scene_name: &str, dark: bool) -> Runtime<AppState> {
        let mut rt =
            build_app(None, None).headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(dark, 2.0));
        let (_, apply_scene) = SCENES
            .iter()
            .find(|(name, _)| *name == scene_name)
            .unwrap_or_else(|| panic!("unknown test scene '{scene_name}'"));
        apply_scene(&mut rt.state);
        rt.frame(0.0);
        rt
    }

    #[test]
    fn all_eleven_scenes_render_cleanly_in_dark_and_light_with_zero_duplicate_keys() {
        let all_scene_names = [
            "default",
            "overview",
            "providers",
            "routing",
            "combos",
            "agents",
            "fusion",
            "logs",
            "usage",
            "quotas",
            "keys",
            "settings",
            "palette",
        ];

        for scene_name in all_scene_names {
            for dark in [true, false] {
                let mut rt = headless_for_scene(scene_name, dark);
                let dups = rt.duplicate_keys();
                assert!(
                    dups.is_empty(),
                    "scene '{scene_name}' (dark={dark}) produced duplicate keys: {dups:?}"
                );
                assert!(
                    rt.find("ur-shell-root").is_some(),
                    "scene '{scene_name}' (dark={dark}) missing root shell"
                );
                assert!(
                    rt.find("ur-window-titlebar").is_some(),
                    "scene '{scene_name}' (dark={dark}) missing WindowTitlebar"
                );
                assert!(
                    rt.find("ur-sidebar").is_some(),
                    "scene '{scene_name}' (dark={dark}) missing sidebar"
                );
                assert!(
                    rt.find("ur-main-viewport").is_some(),
                    "scene '{scene_name}' (dark={dark}) missing main viewport"
                );

                // Verify advancing a second frame also remains clean with zero duplicates.
                rt.frame(0.016);
                assert!(
                    rt.duplicate_keys().is_empty(),
                    "scene '{scene_name}' (dark={dark}) had duplicate keys after settle frame"
                );
            }
        }
    }

    #[test]
    fn sidebar_clicks_switch_all_ten_pages_cleanly_with_zero_duplicate_keys() {
        let mut rt = headless_for_scene("overview", true);
        assert_eq!(rt.state.page, NavPage::Overview);

        for &page in NavPage::ALL {
            let key = format!("nav-{}", page.id());
            assert!(
                rt.find(&key).is_some(),
                "sidebar nav item '{key}' must be mounted"
            );
            rt.click(&key);
            rt.frame(0.016);
            assert_eq!(
                rt.state.page, page,
                "clicking '{key}' should switch active page to {page:?}"
            );
            assert!(
                rt.duplicate_keys().is_empty(),
                "page {page:?} after sidebar click must have zero duplicate keys"
            );
        }
    }

    #[test]
    fn command_palette_cmd_k_and_keyboard_navigation_work_cleanly() {
        let mut rt = headless_for_scene("overview", true);
        assert!(!rt.state.command_palette_open);

        let cmd_k = KeyEvent {
            key: Key::Command('k'),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        };

        // Open with ⌘K
        rt.key(cmd_k.clone());
        rt.frame(0.016);
        assert!(rt.state.command_palette_open);
        assert!(rt.find("palette-dialog").is_some());
        assert!(rt.duplicate_keys().is_empty());

        // Move down to item 1 ("Go to Providers") and execute with Enter
        rt.key(KeyEvent::from(Key::Down));
        rt.frame(0.032);
        assert_eq!(rt.state.palette_selected, 1);

        rt.key(KeyEvent::from(Key::Enter));
        rt.frame(0.048);
        assert!(!rt.state.command_palette_open);
        assert_eq!(rt.state.page, NavPage::Providers);

        // Re-open with ⌘K and dismiss cleanly with Escape
        rt.key(cmd_k.clone());
        rt.frame(0.064);
        assert!(rt.state.command_palette_open);

        rt.key(KeyEvent::from(Key::Escape));
        rt.frame(0.080);
        assert!(!rt.state.command_palette_open);

        // Toggle open and close via second ⌘K
        rt.key(cmd_k.clone());
        rt.frame(0.096);
        assert!(rt.state.command_palette_open);

        rt.key(cmd_k);
        rt.frame(0.112);
        assert!(!rt.state.command_palette_open);
    }

    #[test]
    fn cmd_number_shortcuts_and_sidebar_collapse_shortcut_work() {
        let mut rt = headless_for_scene("overview", false);

        let mappings: [(char, NavPage); 10] = [
            ('1', NavPage::Overview),
            ('2', NavPage::Providers),
            ('3', NavPage::Routing),
            ('4', NavPage::Combos),
            ('5', NavPage::Agents),
            ('6', NavPage::Fusion),
            ('7', NavPage::Logs),
            ('8', NavPage::Usage),
            ('9', NavPage::KeysMcp),
            ('0', NavPage::Settings),
        ];

        for (digit, expected_page) in mappings {
            rt.key(KeyEvent {
                key: Key::Command(digit),
                mods: Mods {
                    cmd: true,
                    ..Mods::default()
                },
            });
            rt.frame(0.016);
            assert_eq!(
                rt.state.page, expected_page,
                "⌘{digit} must switch to {expected_page:?}"
            );
            assert!(rt.duplicate_keys().is_empty());
        }

        // ⌘\ toggles sidebar collapse and icon rail keeps working cleanly.
        assert!(!rt.state.sidebar_collapsed);
        rt.key(KeyEvent {
            key: Key::Command('\\'),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        });
        rt.frame(0.032);
        assert!(rt.state.sidebar_collapsed);
        assert!(rt.duplicate_keys().is_empty());

        // Clicking collapsed icon-rail nav button switches page cleanly.
        rt.click("nav-routing");
        rt.frame(0.048);
        assert_eq!(rt.state.page, NavPage::Routing);
        assert!(rt.duplicate_keys().is_empty());
    }

    #[test]
    fn toast_stack_renders_and_auto_dismisses_on_poll() {
        let mut rt = headless_for_scene("overview", true);
        rt.state.now_secs = 1.0;
        rt.state.push_toast(
            "Saved routing profile",
            Some("Revision rev_42".to_string()),
            StatusTone::Success,
        );
        rt.frame(1.0);
        assert_eq!(rt.state.toasts.len(), 1);
        assert!(rt.duplicate_keys().is_empty());

        // Advance past the 4.2s toast TTL -> poll prunes expired toast automatically.
        rt.frame(10.0);
        assert!(rt.state.toasts.is_empty());
    }
}
