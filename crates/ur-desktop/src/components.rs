//! Reusable Cloudflare Kumo + Emil Kowalski Craft Component Kit for Ultimate Router (`ur-desktop`).
//!
//! Built directly on `rune::El`, `rune_kit::Kit`, and `crate::theme::KumoTokens`:
//! - Signature two-layer `layer_card` with concentric corners (`12px` outer / `4px` tray / `8px` inner)
//! - Crisp tabular-numeral `kpi_card` and `quota_meter`
//! - Semantic `status_pill` with 6px dot and accessible contrast
//! - Authentic Cobalt Blue primary, neutral secondary, ghost, and destructive buttons with `0.97`
//!   tactile press feedback and instant hover snapping
//! - `provider_icon_el` with smart alias normalization over `rune_theme_opencode::provider_icons`
//!   and crisp monochrome monogram fallback tiles
//! - `section_header`, `empty_state`, `brand_mark` (Cloudflare Orange geometric router emblem),
//!   and `nav_item` (with automatic `tx.instant()` selection snapping)

use std::borrow::Cow;

use rune::{
    Align, Color, Current, Cursor, El, Icon, IntoPressHandler, Shadow, TextStyle, TxHandler, col,
    el, icon, row, text,
};
use rune_kit::Kit;

use crate::theme::{KumoTokens, motion, tabular, ty};

/// Semantic status tone for Kumo badges, progress meters, and KPI deltas.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StatusTone {
    Success,
    Warning,
    Danger,
    Info,
    Neutral,
    Brand,
    Orange,
}

impl StatusTone {
    /// Solid status indicator / fill accent color.
    pub fn accent(self, t: &KumoTokens) -> Color {
        match self {
            StatusTone::Success => t.success,
            StatusTone::Warning => t.warning,
            StatusTone::Danger => t.danger,
            StatusTone::Info => t.info,
            StatusTone::Neutral => t.text_subtle,
            StatusTone::Brand => t.brand,
            StatusTone::Orange => t.brand_orange,
        }
    }

    /// Subtle tinted background surface for status pills and callouts.
    pub fn tint(self, t: &KumoTokens) -> Color {
        match self {
            StatusTone::Success => t.success_tint,
            StatusTone::Warning => t.warning_tint,
            StatusTone::Danger => t.danger_tint,
            StatusTone::Info => t.info_tint,
            StatusTone::Neutral => t.tint,
            StatusTone::Brand => t.brand_tint,
            StatusTone::Orange => t.orange_tint,
        }
    }

    /// Accessible foreground text color paired with `self.tint(t)`.
    pub fn text(self, t: &KumoTokens) -> Color {
        match self {
            StatusTone::Success => t.success_text,
            StatusTone::Warning => t.warning_text,
            StatusTone::Danger => t.danger_text,
            StatusTone::Info => t.info_text,
            StatusTone::Neutral => t.text_default,
            StatusTone::Brand => t.brand_text,
            StatusTone::Orange => t.orange_text,
        }
    }
}

/// Kumo button density sizing (`Sm = 28px`, `Base = 34px`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ButtonSize {
    Sm,
    Base,
}

impl ButtonSize {
    pub const fn height(self) -> f32 {
        match self {
            ButtonSize::Sm => 28.0,
            ButtonSize::Base => 34.0,
        }
    }

    pub const fn px(self) -> f32 {
        match self {
            ButtonSize::Sm => 10.0,
            ButtonSize::Base => 14.0,
        }
    }

    pub const fn text_style(self) -> TextStyle {
        match self {
            ButtonSize::Sm => ty::CAPTION_MEDIUM,
            ButtonSize::Base => ty::SECONDARY_MEDIUM,
        }
    }
}

/// Precision geometric router-node emblem rendered inside [`brand_mark`].
/// Depicts three routed upstream nodes converging cleanly through a central gateway hub.
static BRAND_PIXELS: std::sync::LazyLock<rune::Pixels> = std::sync::LazyLock::new(|| {
    rune::Pixels::from_rgba(64, 64, include_bytes!("brand-64.rgba").to_vec())
});

/// Signature Cloudflare Kumo two-layer `LayerCard`.
///
/// Renders an outer `elevated` tray (`radius = 12px`, `padding = 4px`, `1px hairline` border)
/// wrapping an optional header strip and an inner `base` panel with concentric corner radius
/// (`concentric_radius(12.0, 4.0) == 8.0`), `1px line` border, and a subtle ambient shadow.
///
/// **Design law:** NEVER nest a `layer_card` inside another `layer_card`.
pub fn layer_card(t: &KumoTokens, header: Option<El>, body: El) -> El {
    const OUTER_RADIUS: f32 = 12.0;
    const TRAY_PADDING: f32 = 4.0;
    let inner_radius = motion::concentric_radius(OUTER_RADIUS, TRAY_PADDING);

    let mut outer = col()
        .w_full()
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
        .padding(16.0)
        .child(body);

    outer.child(inner)
}

/// Crisp Kumo KPI metric card with tabular numerals, optical alignment, restrained neutral
/// framing, subtle accent indicator dot, and optional status delta pill.
pub fn kpi_card(
    k: &Kit,
    t: &KumoTokens,
    label: &str,
    value: impl Into<String>,
    delta: Option<(&str, StatusTone)>,
    accent: Color,
) -> El {
    let header_row = row()
        .w_full()
        .items_center()
        .gap(7.0)
        .child(el().size(6.0, 6.0).radius(999.0).fill(accent))
        .child(
            text(label)
                .font(ty::CAPTION_MEDIUM)
                .color(t.text_subtle)
                .min_w(0.0)
                .truncate(),
        );

    let mut card = col()
        .w_full()
        .fill(t.base)
        .radius(k.radius.lg)
        .continuous_corners()
        .border(1.0, t.line)
        .box_shadow(Shadow {
            y: 1.0,
            blur: 2.0,
            color: t.shadow_ambient,
            ..Shadow::default()
        })
        .padding(16.0)
        .gap(10.0)
        .child(header_row)
        .child(
            text(value.into())
                .font(tabular(ty::H1))
                .color(t.text_strong)
                .truncate(),
        );
    if let Some((delta_text, tone)) = delta {
        card = card.child(row().child(status_pill(k, t, delta_text, tone)));
    }
    card
}

/// Kumo tinted rounded-full status pill with a crisp 6px status indicator dot and tabular-numeral
/// 12px weight-500 label.
pub fn status_pill(k: &Kit, t: &KumoTokens, label: &str, tone: StatusTone) -> El {
    let dot_color = tone.accent(t);
    let ring_alpha = if k.dark { 0.26 } else { 0.16 };

    row()
        .role("status")
        .items_center()
        .gap(6.0)
        .h(22.0)
        .px(8.0)
        .radius(999.0)
        .fill(tone.tint(t))
        .border(1.0, dot_color.alpha(ring_alpha))
        .child(el().size(6.0, 6.0).radius(999.0).fill(dot_color))
        .child(
            text(label)
                .font(tabular(ty::CAPTION_MEDIUM))
                .color(tone.text(t))
                .single_line(),
        )
}

fn base_button<M>(
    k: &Kit,
    t: &KumoTokens,
    key: impl Into<String>,
    label: &str,
    size: ButtonSize,
    fg: Color,
    on_press: impl IntoPressHandler<M>,
) -> El {
    row()
        .key(key.into())
        .role("button")
        .label(label)
        .h(size.height())
        .px(size.px())
        .center()
        .gap(6.0)
        .radius(k.radius.md)
        .continuous_corners()
        .cursor(Cursor::Pointer)
        .press_scale(motion::PRESS_SCALE)
        .hover_motion(motion::INSTANT, motion::HOVER_EXIT)
        .press_motion(motion::INSTANT, motion::SNAP)
        .focus_ring(2.0, 2.0, t.brand)
        .on_press(on_press)
        .child(text(label).font(size.text_style()).color(fg).single_line())
}

/// Cloudflare Kumo primary Cobalt Blue CTA button with OKLCH-calibrated top gradient, 1px top
/// highlight sheen, crisp ring, instant hover snap, and Emil's `0.97` tactile press feedback.
pub fn kumo_primary_button<M>(
    k: &Kit,
    t: &KumoTokens,
    key: impl Into<String>,
    label: &str,
    size: ButtonSize,
    on_press: impl IntoPressHandler<M>,
) -> El {
    base_button(k, t, key, label, size, t.text_on_brand, on_press)
        .fill(t.brand)
        .gradient(t.primary_grad_top, t.brand)
        .hover_fill(t.brand_hover)
        .press_fill(t.brand_ring)
        .border(1.0, t.brand_ring)
        .box_shadow(Shadow {
            y: 1.0,
            color: t.top_sheen,
            inset: true,
            ..Shadow::default()
        })
        .box_shadow(Shadow {
            y: 1.0,
            blur: 2.0,
            color: t.shadow_drop,
            ..Shadow::default()
        })
}

/// Cloudflare Kumo secondary neutral control button (`t.control` fill, `t.line` ring, crisp drop).
pub fn kumo_secondary_button<M>(
    k: &Kit,
    t: &KumoTokens,
    key: impl Into<String>,
    label: &str,
    size: ButtonSize,
    on_press: impl IntoPressHandler<M>,
) -> El {
    base_button(k, t, key, label, size, t.text_default, on_press)
        .fill(t.control)
        .hover_fill(t.fill_hover)
        .press_fill(t.tint)
        .border(1.0, t.line)
        .hover_border(t.interact)
        .box_shadow(Shadow {
            y: 1.0,
            blur: 2.0,
            color: t.shadow_ambient,
            ..Shadow::default()
        })
}

/// Cloudflare Kumo ghost button (transparent at rest, subtle `t.tint` fill on hover).
pub fn effort_control(
    k: &Kit,
    t: &KumoTokens,
    key: &'static str,
    current: &str,
    update: impl Fn(&mut crate::state::AppState, &'static str) + 'static,
) -> El {
    let levels = [
        "default", "low", "medium", "high", "xhigh", "max", "ultra", "none",
    ];
    let index = levels.iter().position(|&v| v == current).unwrap_or(0);
    let next = levels[(index + 1) % levels.len()];
    kumo_ghost_button(
        k,
        t,
        key,
        &format!("Effort: {}  ›", levels[index]),
        ButtonSize::Sm,
        move |st: &mut crate::state::AppState| update(st, next),
    )
}

pub fn target_effort(
    k: &Kit,
    t: &KumoTokens,
    key: &'static str,
    value: &str,
    edit: fn(&mut crate::state::AppState) -> &mut rune::TextEdit,
) -> El {
    fn split(value: &str) -> (&str, &str) {
        if let Some((base, level)) = value
            .trim()
            .strip_suffix(')')
            .and_then(|v| v.rsplit_once('('))
            && level.parse::<ur_core::ThinkingLevel>().is_ok()
        {
            return (base, level);
        }
        (value.trim(), "default")
    }
    let current = split(value.lines().next().unwrap_or_default()).1;
    effort_control(k, t, key, current, move |st, level| {
        let field = edit(st);
        let updated = field
            .text
            .lines()
            .map(|line| {
                let base = split(line).0;
                if level == "default" || base.is_empty() {
                    base.to_owned()
                } else {
                    format!("{base}({level})")
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        field.replace_text(updated);
    })
}

pub fn kumo_ghost_button<M>(
    k: &Kit,
    t: &KumoTokens,
    key: impl Into<String>,
    label: &str,
    size: ButtonSize,
    on_press: impl IntoPressHandler<M>,
) -> El {
    base_button(k, t, key, label, size, t.text_default, on_press)
        .fill(Color::TRANSPARENT)
        .hover_fill(t.tint)
        .press_fill(t.fill)
}

/// Cloudflare Kumo destructive danger button with calibrated top gradient and crisp red ring.
pub fn kumo_danger_button<M>(
    k: &Kit,
    t: &KumoTokens,
    key: impl Into<String>,
    label: &str,
    size: ButtonSize,
    on_press: impl IntoPressHandler<M>,
) -> El {
    base_button(k, t, key, label, size, t.text_on_brand, on_press)
        .fill(t.danger)
        .gradient(t.danger_grad_top, t.danger)
        .hover_fill(t.danger_hover)
        .press_fill(t.danger_ring)
        .border(1.0, t.danger_ring)
        .box_shadow(Shadow {
            y: 1.0,
            color: t.top_sheen,
            inset: true,
            ..Shadow::default()
        })
        .box_shadow(Shadow {
            y: 1.0,
            blur: 2.0,
            color: t.shadow_drop,
            ..Shadow::default()
        })
}

/// Normalizes common Ultimate Router provider aliases to canonical
/// `rune_theme_opencode::provider_icons::named` slugs.
pub fn normalize_provider_slug(slug: &str) -> Cow<'_, str> {
    let trimmed = slug.trim();
    let lower_owned;
    let lowered: &str = if trimmed.bytes().all(|b| !b.is_ascii_uppercase()) {
        trimmed
    } else {
        lower_owned = trimmed.to_ascii_lowercase();
        &lower_owned
    };

    let canonical = match lowered {
        "claude" | "claude-code" | "claude-ai" | "anthropic-claude" => Some("anthropic"),
        "codex" | "openai-codex" | "chatgpt" | "gpt" | "openai-api" => Some("openai"),
        "gemini" | "gemini-cli" | "google-ai" | "google-gemini" | "google-aistudio"
        | "aistudio" => Some("google"),
        "ollama" | "ollama-local" | "ollama-cloud" => Some("ollama-cloud"),
        "glm" | "zhipu" | "zhipu-ai" | "bigmodel" | "chatglm" => Some("zhipuai"),
        "kimi" | "kimi-k2" | "moonshot" | "moonshot-ai" => Some("moonshotai"),
        "bedrock" | "aws" | "aws-bedrock" => Some("amazon-bedrock"),
        "vertex" | "vertex-ai" | "gcp-vertex" => Some("google-vertex"),
        "vertex-anthropic" | "vertex-claude" => Some("google-vertex-anthropic"),
        "github" | "copilot" | "gh-copilot" => Some("github-copilot"),
        "together" | "together-ai" => Some("togetherai"),
        "fireworks" | "fireworksai" => Some("fireworks-ai"),
        "cloudflare" | "cf" | "workers-ai" | "cloudflare-workers" => Some("cloudflare-ai-gateway"),
        "qwen" | "dashscope" | "aliyun" | "alibaba-cloud" => Some("alibaba"),
        "grok" | "x-ai" | "x.ai" => Some("xai"),
        "mistralai" | "mistral-ai" | "codestral" => Some("mistral"),
        "azure-openai" | "azure-ai" => Some("azure"),
        "lm-studio" | "lm_studio" => Some("lmstudio"),
        "hf" | "hugging-face" => Some("huggingface"),
        "open-router" => Some("openrouter"),
        "deep-seek" => Some("deepseek"),
        "deep-infra" => Some("deepinfra"),
        "silicon-flow" => Some("siliconflow"),
        "novita" => Some("novita-ai"),
        "mini-max" => Some("minimax"),
        "meta-llama" | "llama-api" => Some("meta"),
        _ => None,
    };

    match canonical {
        Some(mapped) => Cow::Borrowed(mapped),
        None if trimmed.bytes().all(|b| !b.is_ascii_uppercase()) => Cow::Borrowed(trimmed),
        None => Cow::Owned(trimmed.to_ascii_lowercase()),
    }
}

fn register_provider_icon_pack() -> &'static Result<usize, String> {
    static PACK: std::sync::OnceLock<Result<usize, String>> = std::sync::OnceLock::new();
    PACK.get_or_init(|| {
        rune_theme_opencode::provider_icons::register_provider_icons_json(
            ur_providers::icons::PROVIDER_ICON_PACK,
        )
        .map_err(|err| {
            eprintln!("Could not register bundled provider marks: {err}");
            err.to_string()
        })
    })
}

fn resolve_provider_icon(slug: &str, normalized: &str) -> Option<&'static rune::Icon> {
    let _ = register_provider_icon_pack();
    let named = rune_theme_opencode::provider_icons::named;
    let catalog_key = ur_providers::ProviderRegistry::global()
        .get(slug)
        .and_then(ur_providers::icons::provider_icon_key);
    catalog_key
        .and_then(named)
        .or_else(|| named(slug))
        .or_else(|| named(normalized))
}

fn provider_monogram(provider_name: &str, icon_slug: &str) -> String {
    let source = if !provider_name.trim().is_empty() {
        provider_name.trim()
    } else {
        icon_slug.trim()
    };

    let words: Vec<&str> = source
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();

    let mut out = String::with_capacity(2);
    if words.len() >= 2 {
        for word in words.iter().take(2) {
            if let Some(ch) = word.chars().next() {
                for upper in ch.to_uppercase() {
                    out.push(upper);
                }
            }
        }
    } else if let Some(first) = words.first() {
        for ch in first.chars().take(2) {
            for upper in ch.to_uppercase() {
                out.push(upper);
            }
        }
    }

    if out.is_empty() {
        out.push('?');
    }
    out
}

/// Renders a crisp Kumo framed provider mark using `rune_theme_opencode::provider_icons::named`
/// (after alias normalization via [`normalize_provider_slug`]), falling back to a clean monochrome
/// monogram tile whenever no SVG mark exists for the provider.
pub fn provider_icon_el(
    k: &Kit,
    t: &KumoTokens,
    icon_slug: &str,
    provider_name: &str,
    size: f32,
) -> El {
    let tile_size = size.max(16.0);
    let corner_radius = (tile_size * 0.25).clamp(k.radius.xs, k.radius.md);
    let normalized = normalize_provider_slug(icon_slug);

    let tile = row()
        .size(tile_size, tile_size)
        .radius(corner_radius)
        .continuous_corners()
        .fill(t.tint)
        .border(1.0, t.hairline)
        .center();

    if let Some(svg) = resolve_provider_icon(icon_slug, normalized.as_ref()) {
        let glyph_size = (tile_size * 0.62).round().max(11.0);
        let mut mark = icon(svg, glyph_size).color(t.text_default);
        // Protect dark-mode contrast for catalog marks authored with hardcoded black fills.
        if svg.body.contains("fill=\"#000000\"") {
            mark = mark.icon_one_color();
        }
        tile.child(mark)
    } else {
        let monogram = provider_monogram(provider_name, icon_slug);
        let font_size = (tile_size * 0.36).clamp(9.0, 15.0);
        tile.child(
            text(monogram)
                .font(TextStyle::new(font_size, 600.0).tracking(-0.2))
                .color(t.text_default)
                .single_line(),
        )
    }
}

/// Kumo rounded-full quota/utilization meter with `t.fill` track, semantic status or Cobalt Blue
/// fill bar, and `tabular-nums` usage readout.
pub fn quota_meter(
    _k: &Kit,
    t: &KumoTokens,
    label: &str,
    used_text: &str,
    fraction: f32,
    tone: StatusTone,
) -> El {
    let clamped = if fraction.is_finite() {
        fraction.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let bar_color = tone.accent(t);
    let track_bg = t.fill;

    let mut track = row()
        .w_full()
        .h(6.0)
        .fill(track_bg)
        .radius(999.0)
        .clip_rounded(999.0);

    if clamped > 0.0 {
        track = track.child(el().h_full().w_frac(clamped).fill(bar_color).radius(999.0));
    }

    col()
        .w_full()
        .gap(6.0)
        .role("progressbar")
        .label(label)
        .range_value(f64::from(clamped * 100.0), 0.0, 100.0)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    text(label)
                        .font(ty::CAPTION_MEDIUM)
                        .color(t.text_default)
                        .single_line(),
                )
                .child(
                    text(used_text)
                        .font(tabular(ty::CAPTION_MEDIUM))
                        .color(t.text_subtle)
                        .single_line(),
                ),
        )
        .child(track)
}

/// Clean Kumo page/section header: `20px` semibold `-0.02em` tracking title + subtle `13px`
/// subtitle + optional right-aligned trailing controls.
pub fn section_header(
    _k: &Kit,
    t: &KumoTokens,
    title: &str,
    subtitle: &str,
    trailing: Option<El>,
) -> El {
    let mut left = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(3.0)
        .child(text(title).font(ty::H2).color(t.text_strong));

    if !subtitle.is_empty() {
        left = left.child(
            text(subtitle)
                .font(ty::SECONDARY)
                .color(t.text_subtle)
                .wrap(),
        );
    }

    let mut header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(16.0)
        .child(left);

    if let Some(slot) = trailing {
        header = header.child(row().items_center().gap(8.0).child(slot));
    }

    header
}

/// Cloudflare Kumo `Empty` state card (`t.control` fill, `12px` continuous corners, `t.fill`
/// border, centered calm hierarchy, optional primary/secondary CTA).
pub fn empty_state(k: &Kit, t: &KumoTokens, title: &str, subtitle: &str, action: Option<El>) -> El {
    let mut card = col()
        .w_full()
        .fill(t.control)
        .radius(k.radius.lg)
        .continuous_corners()
        .border(1.0, t.fill)
        .px(24.0)
        .py(36.0)
        .center()
        .gap(8.0)
        .child(
            row()
                .size(36.0, 36.0)
                .radius(k.radius.md)
                .continuous_corners()
                .fill(t.tint)
                .border(1.0, t.hairline)
                .center()
                .child(icon(k.glyph.dash, 16.0).color(t.text_subtle)),
        )
        .child(
            text(title)
                .font(ty::H3)
                .color(t.text_strong)
                .align(Align::Center),
        )
        .child(
            text(subtitle)
                .font(ty::SECONDARY)
                .color(t.text_subtle)
                .wrap()
                .align(Align::Center)
                .max_w(420.0),
        );

    if let Some(cta) = action {
        card = card.child(row().pt(8.0).child(cta));
    }

    card
}

/// Same artwork as the packaged app icon, downsampled from docs/assets/logo-mark.png.
pub fn brand_mark(_k: &Kit, t: &KumoTokens, compact: bool) -> El {
    let emblem = row().size(26.0, 26.0).pixels(&BRAND_PIXELS);

    if compact {
        return emblem;
    }

    row().items_center().gap(10.0).child(emblem).child(
        text("Ultimate Router")
            .font(ty::BODY_SEMIBOLD)
            .color(t.text_strong)
            .single_line(),
    )
}

/// Cloudflare Kumo sidebar navigation row (`min_h = 34px` / `min-h-8.5`, `rounded-lg`,
/// instant selection via `tx.instant()`, `t.tint` hover/active surface, optional leading icon,
/// and optional `tabular-nums` counter badge).
#[allow(clippy::too_many_arguments)]
pub fn nav_item<M>(
    k: &Kit,
    t: &KumoTokens,
    key: impl Into<String>,
    label: &str,
    icon_src: Option<&'static Icon>,
    active: bool,
    badge: Option<&str>,
    on_select: impl IntoPressHandler<M>,
) -> El {
    let bg = if active { t.tint } else { Color::TRANSPARENT };
    let text_color = if active { t.text_strong } else { t.text_subtle };
    let icon_color = if active { t.brand } else { t.text_subtle };
    let label_style = if active {
        ty::SECONDARY_MEDIUM
    } else {
        ty::SECONDARY
    };

    let mut leading = row().items_center().gap(9.0).grow(1.0).min_w(0.0);

    if let Some(svg) = icon_src {
        leading = leading.child(icon(svg, 15.0).color(icon_color));
    }

    leading = leading.child(
        text(label)
            .font(label_style)
            .color(text_color)
            .single_line(),
    );

    let accessible_label = match badge {
        Some(count) => format!("{label} {count}"),
        None => label.to_string(),
    };

    let mut item = row()
        .key(key.into())
        .role("button")
        .label(accessible_label)
        .w_full()
        .min_h(34.0)
        .px(10.0)
        .py(6.0)
        .items_center()
        .justify_between()
        .gap(8.0)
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
        .chain_on_press(on_select)
        .child(leading);

    if active {
        item = item.current(Current::Page);
    }

    if let Some(count) = badge {
        item = item.child(
            row()
                .h(18.0)
                .px(6.0)
                .center()
                .radius(999.0)
                .fill(if active { t.base } else { t.tint })
                .border(1.0, t.hairline)
                .child(
                    text(count)
                        .font(tabular(ty::CAPTION_MEDIUM))
                        .color(if active {
                            t.text_default
                        } else {
                            t.text_subtle
                        })
                        .single_line(),
                ),
        );
    }

    item
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{kumo_kit, kumo_tokens};
    use rune::{Cx, Env, Runtime};

    #[test]
    fn provider_slug_normalization_maps_all_major_aliases_to_real_icons() {
        let cases = [
            ("claude", "anthropic"),
            ("Claude-Code", "anthropic"),
            ("codex", "openai"),
            ("chatgpt", "openai"),
            ("gemini", "google"),
            ("ollama-local", "ollama-cloud"),
            ("glm", "zhipuai"),
            ("kimi", "moonshotai"),
            ("bedrock", "amazon-bedrock"),
            ("vertex", "google-vertex"),
            ("github", "github-copilot"),
            ("together", "togetherai"),
            ("fireworks", "fireworks-ai"),
            ("cloudflare", "cloudflare-ai-gateway"),
            ("qwen", "alibaba"),
            ("grok", "xai"),
            ("mistralai", "mistral"),
            ("azure-openai", "azure"),
            ("lm-studio", "lmstudio"),
            ("hf", "huggingface"),
        ];

        for (raw, expected) in cases {
            let normalized = normalize_provider_slug(raw);
            assert_eq!(
                normalized.as_ref(),
                expected,
                "alias {raw:?} should normalize to {expected:?}"
            );
            assert!(
                rune_theme_opencode::provider_icons::named(normalized.as_ref()).is_some(),
                "normalized slug {expected:?} must exist in opencode provider_icons catalog"
            );
        }
    }

    #[test]
    fn bundled_provider_marks_validate_in_rune() {
        assert!(register_provider_icon_pack().as_ref().unwrap() > &0);
        let workbuddy = resolve_provider_icon("workbuddy", "workbuddy").unwrap();
        let codebuddy = resolve_provider_icon("codebuddy-intl", "codebuddy-intl").unwrap();
        assert_eq!(workbuddy.name, "workbuddy");
        assert_eq!(codebuddy.name, "codebuddy");
        assert_ne!(workbuddy.body, codebuddy.body);
        for provider in [
            "codex",
            "github",
            "antigravity",
            "minimax-code-global",
            "kiro",
        ] {
            assert!(
                resolve_provider_icon(provider, provider).is_some(),
                "missing {provider}"
            );
        }
        assert!(
            resolve_provider_icon("my-private-custom-provider", "my-private-custom-provider")
                .is_none()
        );
    }

    #[test]
    fn provider_monogram_generates_crisp_initials() {
        assert_eq!(provider_monogram("OpenAI Codex", "codex"), "OC");
        assert_eq!(provider_monogram("Antigravity", "antigravity"), "AN");
        assert_eq!(provider_monogram("", "local-vllm"), "LV");
        assert_eq!(provider_monogram("   ", ""), "?");
    }

    #[test]
    fn all_components_render_cleanly_in_light_and_dark_headless_runtime() {
        #[derive(Default)]
        struct TestState {
            dark: bool,
            clicks: usize,
            active_nav: &'static str,
        }

        fn test_view(s: &TestState, _cx: &mut Cx<TestState>) -> El {
            let k = kumo_kit(s.dark);
            let t = kumo_tokens(s.dark);

            col()
                .w_full()
                .h_full()
                .fill(t.canvas)
                .padding(20.0)
                .gap(16.0)
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .child(brand_mark(k, &t, false))
                        .child(brand_mark(k, &t, true)),
                )
                .child(section_header(
                    k,
                    &t,
                    "Overview",
                    "Live gateway routing health and quotas",
                    Some(
                        row()
                            .gap(8.0)
                            .child(kumo_primary_button(
                                k,
                                &t,
                                "btn-primary",
                                "Add Provider",
                                ButtonSize::Base,
                                |st: &mut TestState| st.clicks += 1,
                            ))
                            .child(kumo_secondary_button(
                                k,
                                &t,
                                "btn-secondary",
                                "Export",
                                ButtonSize::Sm,
                                |st: &mut TestState| st.clicks += 1,
                            ))
                            .child(kumo_ghost_button(
                                k,
                                &t,
                                "btn-ghost",
                                "Refresh",
                                ButtonSize::Sm,
                                |st: &mut TestState| st.clicks += 1,
                            ))
                            .child(kumo_danger_button(
                                k,
                                &t,
                                "btn-danger",
                                "Reset",
                                ButtonSize::Sm,
                                |st: &mut TestState| st.clicks += 1,
                            )),
                    ),
                ))
                .child(
                    row()
                        .w_full()
                        .gap(12.0)
                        .child(kpi_card(
                            k,
                            &t,
                            "Requests / min",
                            "1,428",
                            Some(("+12.4%", StatusTone::Success)),
                            t.chart[0],
                        ))
                        .child(kpi_card(
                            k,
                            &t,
                            "Error Rate",
                            "0.18%",
                            Some(("Degraded", StatusTone::Warning)),
                            t.danger,
                        )),
                )
                .child(layer_card(
                    &t,
                    Some(
                        row()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .child(
                                text("Active Providers")
                                    .font(ty::CAPTION_SEMIBOLD)
                                    .color(t.text_subtle),
                            )
                            .child(status_pill(k, &t, "All Healthy", StatusTone::Success)),
                    ),
                    col()
                        .w_full()
                        .gap(12.0)
                        .child(
                            row()
                                .gap(10.0)
                                .items_center()
                                .child(provider_icon_el(k, &t, "claude", "Claude", 32.0))
                                .child(provider_icon_el(k, &t, "codex", "Codex", 32.0))
                                .child(provider_icon_el(k, &t, "gemini", "Gemini", 32.0))
                                .child(provider_icon_el(k, &t, "custom-vllm", "Local vLLM", 32.0)),
                        )
                        .child(quota_meter(
                            k,
                            &t,
                            "Anthropic 5h Window",
                            "64% used",
                            0.64,
                            StatusTone::Brand,
                        ))
                        .child(quota_meter(
                            k,
                            &t,
                            "OpenAI Daily Budget",
                            "92% used",
                            0.92,
                            StatusTone::Danger,
                        )),
                ))
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .child(nav_item(
                            k,
                            &t,
                            "nav-overview",
                            "Overview",
                            Some(k.glyph.search),
                            s.active_nav == "overview",
                            Some("12"),
                            |st: &mut TestState| st.active_nav = "overview",
                        ))
                        .child(nav_item(
                            k,
                            &t,
                            "nav-logs",
                            "Traffic Logs",
                            None,
                            s.active_nav == "logs",
                            None,
                            |st: &mut TestState| st.active_nav = "logs",
                        )),
                )
                .child(empty_state(
                    k,
                    &t,
                    "No routing overrides yet",
                    "Create a model alias or fallback chain to steer traffic automatically.",
                    Some(kumo_secondary_button(
                        k,
                        &t,
                        "btn-empty-cta",
                        "Create Route",
                        ButtonSize::Sm,
                        |st: &mut TestState| st.clicks += 1,
                    )),
                ))
        }

        for dark in [false, true] {
            let state = TestState {
                dark,
                clicks: 0,
                active_nav: "overview",
            };
            let mut rt = Runtime::new(state, test_view, (1280.0, 900.0), Env::new(dark, 2.0));
            rt.frame(0.0);

            assert!(
                rt.duplicate_keys().is_empty(),
                "rendered Kumo component tree must have zero duplicate keys"
            );
            assert!(rt.find("btn-primary").is_some());
            assert!(rt.find_by_role("button", "Add Provider").is_ok());
            assert!(rt.find_by_role("button", "Traffic Logs").is_ok());

            rt.click("btn-primary");
            assert_eq!(rt.state.clicks, 1);

            rt.click("btn-danger");
            assert_eq!(rt.state.clicks, 2);

            rt.click("nav-logs");
            assert_eq!(rt.state.active_nav, "logs");

            let audit = rt.a11y_audit();
            assert!(
                audit.is_empty(),
                "Kumo components must pass Rune a11y_audit cleanly (dark={dark}): {audit:?}"
            );
        }
    }

    #[test]
    fn quota_meter_and_layer_card_edge_cases_render_safely() {
        fn edge_view(_: &(), _cx: &mut Cx<()>) -> El {
            let k = kumo_kit(true);
            let t = kumo_tokens(true);
            col()
                .w_full()
                .h_full()
                .padding(16.0)
                .gap(12.0)
                .child(layer_card(
                    &t,
                    None,
                    col()
                        .w_full()
                        .gap(8.0)
                        .child(quota_meter(
                            k,
                            &t,
                            "NaN Quota",
                            "N/A",
                            f32::NAN,
                            StatusTone::Neutral,
                        ))
                        .child(quota_meter(
                            k,
                            &t,
                            "Underflow",
                            "0%",
                            -0.4,
                            StatusTone::Info,
                        ))
                        .child(quota_meter(
                            k,
                            &t,
                            "Overflow",
                            "100%",
                            2.5,
                            StatusTone::Orange,
                        )),
                ))
        }

        let mut rt = Runtime::new((), edge_view, (800.0, 480.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.duplicate_keys().is_empty());
        assert!(rt.a11y_audit().is_empty());
    }
}
