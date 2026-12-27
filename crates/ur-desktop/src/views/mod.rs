//! Studio view registry and active-page router for Ultimate Router (`ur-desktop`).
//!
//! Exports all 10 Kumo-styled views and dispatches [`AppState::page`] through
//! [`render_active_page`] with normalized viewport padding so every screen aligns
//! cleanly inside the desktop shell without double margins.

pub mod agents;
pub mod combos;
pub mod fusion;
pub mod keys_mcp;
pub mod logs;
pub mod overview;
pub mod providers;
pub mod routing;
pub mod settings;
pub mod usage;

use rune::{El, col};
use rune_kit::Kit;

use crate::state::{AppState, NavPage};
use crate::theme::KumoTokens;

/// Render the currently active studio view into the main desktop viewport.
///
/// Views that already apply their own outer viewport margins (`Overview`, `Providers`,
/// `Routing`, `Combos`) are returned directly; full-bleed scroll and split-pane views
/// receive matching Kumo `24px` horizontal / `22px` vertical margins here.
pub fn render_active_page(s: &AppState, k: &Kit, t: &KumoTokens, layer: &mut Vec<El>) -> El {
    match s.page {
        NavPage::Overview => overview::view(s, k, t, layer),
        NavPage::Providers => providers::view(s, k, t, layer),
        NavPage::Routing => routing::view(s, k, t, layer),
        NavPage::Combos => combos::view(s, k, t, layer),
        NavPage::Agents => padded_split_host("page-wrap-agents", agents::view(s, k, t, layer)),
        NavPage::Fusion => padded_scroll_host("page-wrap-fusion", fusion::view(s, k, t, layer)),
        NavPage::Logs => padded_split_host("page-wrap-logs", logs::view(s, k, t, layer)),
        NavPage::Quotas => padded_scroll_host("page-wrap-quotas", usage::quotas(s, k, t)),
        NavPage::Usage => padded_scroll_host("page-wrap-usage", usage::view(s, k, t, layer)),
        NavPage::KeysMcp => {
            padded_scroll_host("page-wrap-keys-mcp", keys_mcp::view(s, k, t, layer))
        }
        NavPage::Settings => {
            padded_scroll_host("page-wrap-settings", settings::view(s, k, t, layer))
        }
    }
}

fn padded_scroll_host(key: &'static str, child: El) -> El {
    col()
        .key(key)
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .px(24.0)
        .pt(22.0)
        .child(child)
}

fn padded_split_host(key: &'static str, child: El) -> El {
    col()
        .key(key)
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .px(24.0)
        .py(22.0)
        .child(child)
}
