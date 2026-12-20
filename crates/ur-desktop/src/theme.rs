//! Cloudflare Kumo Design System + Emil Kowalski Motion Tokens for Ultimate Router (`ur-desktop`).
//!
//! Enforces Kumo's precision-crafted neutral hierarchy (Light `#fbfbfb` / Dark `#030303` canvas,
//! Cobalt Blue `#056dff` / `#045ede` interactive accents, Cloudflare Orange `#f6821f` reserved
//! exclusively for brand identity marks/wordmarks), Inter + IBM Plex Mono typography (weights
//! 400 / 500 / 600 only — never 700), tabular numerals for dynamic metrics, and Emil Kowalski's
//! critically damped springs, `0.97` tactile press feedback, and explicit ease-out curves.

use std::sync::OnceLock;

use rune::{Color, Shadow, TextStyle};
use rune_kit::{Elevation, Kit, Motion, Palette, Radius, StateColors, TextRoles, Type};

/// Embedded InterVariable + IBM Plex Mono fonts for `AppSpec::fonts`.
pub const FONTS: &[&[u8]] = rune_theme_opencode::FONTS;

/// Sans + monospace font family names for `AppSpec::families`.
pub const FAMILIES: (&str, &str) = rune_theme_opencode::FAMILIES;

/// Exact Cloudflare Kumo semantic tokens for one appearance (Light or Dark).
///
/// Every surface, border, text, status, brand, emphasis gradient, shadow, and 6-series chart
/// token is resolved from Cloudflare Kumo's documented sRGB palette so views stay 100% faithful
/// to Kumo in both light and dark modes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KumoTokens {
    pub dark: bool,

    // ── Surfaces (Kumo 7-tier luminance hierarchy) ──────────────────────────
    /// Application canvas / page background (`#fbfbfb` light / `#030303` dark).
    pub canvas: Color,
    /// Outer elevated tray surface (`#f8f8f8` light / `#060606` dark).
    pub elevated: Color,
    /// Recessed panel / sidebar / layer backdrop (`#f3f3f3` light / `#0b0b0b` dark).
    pub recessed: Color,
    /// Primary content card / inner layer surface (`#ffffff` light / `#0f0f0f` dark).
    pub base: Color,
    /// Form control / secondary button / empty-state surface (`#ffffff` light / `#171717` dark).
    pub control: Color,
    /// Popover / menu / tooltip floating surface (`#fbfbfb` light / `#262626` dark).
    pub overlay: Color,
    /// Subtle hover / active navigation / chip fill (`#f5f5f5` light / `#262626` dark).
    pub tint: Color,
    /// Meter track / muted pill / divider surface (`#e5e5e5` light / `#262626` dark).
    pub fill: Color,
    /// Secondary control hover surface (`#f3f3f3` light / `#262626` dark).
    pub fill_hover: Color,
    /// Strong interactive neutral border / pressed surface (`#d4d4d4` light / `#404040` dark).
    pub interact: Color,
    /// High-contrast inverted surface (`#060606` light / `#fafafa` dark).
    pub contrast: Color,

    // ── Brand & Interactive Accents ─────────────────────────────────────────
    /// Cobalt Blue primary interactive brand (`#056dff` light / `#045ede` dark).
    pub brand: Color,
    /// Cobalt Blue hover state (`#1447e6`).
    pub brand_hover: Color,
    /// Cobalt Blue crisp 1px outer/pressed ring (`#045ede` light / `#0351c1` dark).
    pub brand_ring: Color,
    /// Soft Cobalt Blue tinted surface (`#eff6ff` light / `#12182b` dark).
    pub brand_tint: Color,
    /// High-contrast Cobalt Blue foreground on tint (`#193cb8` light / `#51a2ff` dark).
    pub brand_text: Color,
    /// Cloudflare Orange reserved for brand emblem / wordmark (`#f6821f`).
    pub brand_orange: Color,
    /// Soft warm orange badge tint (`#fff4eb` light / `#2a1808` dark).
    pub orange_tint: Color,
    /// Accessible orange badge foreground (`#9f2d00` light / `#ffd6a7` dark).
    pub orange_text: Color,

    // ── OKLCH-calibrated Emphasis Gradient Top Stops ────────────────────────
    /// Primary Cobalt Blue vertical gradient top stop (`#3c86ff` light / `#3879e5` dark).
    pub primary_grad_top: Color,
    /// Primary Cobalt Blue hover gradient top stop (`#619eff` light / `#5c92ec` dark).
    pub primary_grad_top_hover: Color,
    /// Destructive vertical gradient top stop (`#ff5b57` light / `#f0463e` dark).
    pub danger_grad_top: Color,
    /// Destructive hover gradient top stop (`#ff7d75` light / `#f66b60` dark).
    pub danger_grad_top_hover: Color,
    /// Destructive hover base (`#e7000b` light / `#c10007` dark).
    pub danger_hover: Color,
    /// Destructive 1px ring (`#e7000b` light / `#9f0712` dark).
    pub danger_ring: Color,

    // ── Borders, Focus & Shadows ────────────────────────────────────────────
    /// Structural container border (`rgba(10, 10, 10, 0.10)` light / `#333333` dark).
    pub line: Color,
    /// Subtle hairline divider & outer tray ring (`#e9e9e9` light / `#262626` dark).
    pub hairline: Color,
    /// Keyboard focus outline (`#0b0b0b` light / `#e9e9e9` dark).
    pub focus: Color,
    /// Crisp edge shadow ring (`rgba(0,0,0,0.12)` light / `rgba(255,255,255,0.10)` dark).
    pub shadow_edge: Color,
    /// Soft primary drop shadow (`rgba(0,0,0,0.08)` light / `rgba(0,0,0,0.30)` dark).
    pub shadow_drop: Color,
    /// Subtle ambient card shadow (`rgba(0,0,0,0.05)` light / `rgba(0,0,0,0.28)` dark).
    pub shadow_ambient: Color,
    /// Top 1px inner sheen for filled emphasis controls.
    pub top_sheen: Color,

    // ── Text Hierarchy ──────────────────────────────────────────────────────
    /// Default body & control text (`#171717` light / `#f5f5f5` dark).
    pub text_default: Color,
    /// Strong headings & key metric values (`#0a0a0a` light / `#fafafa` dark).
    pub text_strong: Color,
    /// Secondary descriptions & labels (`#737373` light / `#a1a1a1` dark).
    pub text_subtle: Color,
    /// Input placeholder & muted hints (`#a1a1a1` light / `#737373` dark).
    pub text_placeholder: Color,
    /// Inactive / disabled text (`#d4d4d4` light / `#525252` dark).
    pub text_inactive: Color,
    /// Inverted text on `contrast` surfaces (`#f5f5f5` light / `#171717` dark).
    pub text_inverse: Color,
    /// Pure white ink on filled brand / danger controls.
    pub text_on_brand: Color,
    /// Inline link text (`#193cb8` light / `#51a2ff` dark).
    pub text_link: Color,

    // ── Semantic Status (Accent / Tinted Surface / Foreground Text) ─────────
    pub success: Color,
    pub success_tint: Color,
    pub success_text: Color,

    pub warning: Color,
    pub warning_tint: Color,
    pub warning_text: Color,

    pub danger: Color,
    pub danger_tint: Color,
    pub danger_text: Color,

    pub info: Color,
    pub info_tint: Color,
    pub info_text: Color,

    // ── Kumo 6-Series Chart Palette ─────────────────────────────────────────
    /// `[Cobalt, Amber, Rose, Violet, Teal, Terracotta]`
    pub chart: [Color; 6],
}

/// Returns the complete Cloudflare Kumo semantic token set for `dark` (`true` = Dark Mode,
/// `false` = Light Mode).
pub fn kumo_tokens(dark: bool) -> KumoTokens {
    if dark {
        KumoTokens {
            dark: true,
            canvas: Color::srgb(0x030303),
            elevated: Color::srgb(0x060606),
            recessed: Color::srgb(0x0b0b0b),
            base: Color::srgb(0x0f0f0f),
            control: Color::srgb(0x171717),
            overlay: Color::srgb(0x262626),
            tint: Color::srgb(0x262626),
            fill: Color::srgb(0x262626),
            fill_hover: Color::srgb(0x262626),
            interact: Color::srgb(0x404040),
            contrast: Color::srgb(0xfafafa),

            brand: Color::srgb(0x045ede),
            brand_hover: Color::srgb(0x1447e6),
            brand_ring: Color::srgb(0x0351c1),
            brand_tint: Color::srgb(0x12182b),
            brand_text: Color::srgb(0x51a2ff),
            brand_orange: Color::srgb(0xf6821f),
            orange_tint: Color::srgb(0x2a1808),
            orange_text: Color::srgb(0xffd6a7),

            primary_grad_top: Color::srgb(0x3879e5),
            primary_grad_top_hover: Color::srgb(0x5c92ec),
            danger_grad_top: Color::srgb(0xf0463e),
            danger_grad_top_hover: Color::srgb(0xf66b60),
            danger_hover: Color::srgb(0xc10007),
            danger_ring: Color::srgb(0x9f0712),

            line: Color::srgb(0x333333),
            hairline: Color::srgb(0x262626),
            focus: Color::srgb(0xe9e9e9),
            shadow_edge: Color::srgb_u8(255, 255, 255).alpha(0.10),
            shadow_drop: Color::srgb_u8(0, 0, 0).alpha(0.30),
            shadow_ambient: Color::srgb_u8(0, 0, 0).alpha(0.28),
            top_sheen: Color::WHITE.alpha(0.16),

            text_default: Color::srgb(0xf5f5f5),
            text_strong: Color::srgb(0xfafafa),
            text_subtle: Color::srgb(0xa1a1a1),
            text_placeholder: Color::srgb(0x737373),
            text_inactive: Color::srgb(0x525252),
            text_inverse: Color::srgb(0x171717),
            text_on_brand: Color::WHITE,
            text_link: Color::srgb(0x51a2ff),

            success: Color::srgb(0x00d492),
            success_tint: Color::srgb(0x0e1d15),
            success_text: Color::srgb(0xa4f4cf),

            warning: Color::srgb(0xdb6809),
            warning_tint: Color::srgb(0x2a1c09),
            warning_text: Color::srgb(0xff8904),

            danger: Color::srgb(0xe7000b),
            danger_tint: Color::srgb(0x260c0d),
            danger_text: Color::srgb(0xff6467),

            info: Color::srgb(0x2b7fff),
            info_tint: Color::srgb(0x12182b),
            info_text: Color::srgb(0x51a2ff),

            chart: [
                Color::srgb(0x4290f0),
                Color::srgb(0xeeb720),
                Color::srgb(0xe8649d),
                Color::srgb(0x8d58ee),
                Color::srgb(0x50c3b6),
                Color::srgb(0xd37536),
            ],
        }
    } else {
        KumoTokens {
            dark: false,
            canvas: Color::srgb(0xfbfbfb),
            elevated: Color::srgb(0xf8f8f8),
            recessed: Color::srgb(0xf3f3f3),
            base: Color::srgb(0xffffff),
            control: Color::srgb(0xffffff),
            overlay: Color::srgb(0xfbfbfb),
            tint: Color::srgb(0xf5f5f5),
            fill: Color::srgb(0xe5e5e5),
            fill_hover: Color::srgb(0xf3f3f3),
            interact: Color::srgb(0xd4d4d4),
            contrast: Color::srgb(0x060606),

            brand: Color::srgb(0x056dff),
            brand_hover: Color::srgb(0x1447e6),
            brand_ring: Color::srgb(0x045ede),
            brand_tint: Color::srgb(0xeff6ff),
            brand_text: Color::srgb(0x193cb8),
            brand_orange: Color::srgb(0xf6821f),
            orange_tint: Color::srgb(0xfff4eb),
            orange_text: Color::srgb(0x9f2d00),

            primary_grad_top: Color::srgb(0x3c86ff),
            primary_grad_top_hover: Color::srgb(0x619eff),
            danger_grad_top: Color::srgb(0xff5b57),
            danger_grad_top_hover: Color::srgb(0xff7d75),
            danger_hover: Color::srgb(0xe7000b),
            danger_ring: Color::srgb(0xe7000b),

            line: Color::srgb_u8(10, 10, 10).alpha(0.10),
            hairline: Color::srgb(0xe9e9e9),
            focus: Color::srgb(0x0b0b0b),
            shadow_edge: Color::srgb_u8(0, 0, 0).alpha(0.12),
            shadow_drop: Color::srgb_u8(0, 0, 0).alpha(0.08),
            shadow_ambient: Color::srgb_u8(0, 0, 0).alpha(0.05),
            top_sheen: Color::WHITE.alpha(0.22),

            text_default: Color::srgb(0x171717),
            text_strong: Color::srgb(0x0a0a0a),
            text_subtle: Color::srgb(0x737373),
            text_placeholder: Color::srgb(0xa1a1a1),
            text_inactive: Color::srgb(0xd4d4d4),
            text_inverse: Color::srgb(0xf5f5f5),
            text_on_brand: Color::WHITE,
            text_link: Color::srgb(0x193cb8),

            success: Color::srgb(0x009966),
            success_tint: Color::srgb(0xebfdf1),
            success_text: Color::srgb(0x006045),

            warning: Color::srgb(0xfa8900),
            warning_tint: Color::srgb(0xfffaea),
            warning_text: Color::srgb(0xbd6500),

            danger: Color::srgb(0xfb2c36),
            danger_tint: Color::srgb(0xfff3f3),
            danger_text: Color::srgb(0xc10007),

            info: Color::srgb(0x2b7fff),
            info_tint: Color::srgb(0xeff6ff),
            info_text: Color::srgb(0x193cb8),

            chart: [
                Color::srgb(0x4290f0),
                Color::srgb(0xf5b647),
                Color::srgb(0xe8649d),
                Color::srgb(0x8d58ee),
                Color::srgb(0x50c3b6),
                Color::srgb(0xd37536),
            ],
        }
    }
}

/// Applies OpenType tabular numerals (`'tnum' 1`) to any `TextStyle` so counters, latencies,
/// token counts, costs, percentages, and timestamps never jitter horizontally as digits update.
pub const fn tabular(style: TextStyle) -> TextStyle {
    style.features("'tnum' 1")
}

/// Kumo type scale (`12 / 13 / 14 / 16 / 20 / 24 / 30`) with weights `400 / 500 / 600` ONLY
/// (never `700`). Headings use tight `-0.02em` optical tracking; body copy uses `-0.01em`.
pub mod ty {
    use rune::TextStyle;

    /// 30px / 36px weight 600, tracking `-0.02em` (hero / display metric).
    #[allow(dead_code)]
    pub const DISPLAY: TextStyle = TextStyle::new(30.0, 600.0).lh(36.0).tracking(-0.60);

    /// 24px / 30px weight 600, tracking `-0.02em` (page title / KPI value).
    pub const H1: TextStyle = TextStyle::new(24.0, 600.0).lh(30.0).tracking(-0.48);

    /// 20px / 26px weight 600, tracking `-0.02em` (section heading).
    pub const H2: TextStyle = TextStyle::new(20.0, 600.0).lh(26.0).tracking(-0.40);

    /// 16px / 22px weight 600, tracking `-0.02em` (card / panel heading).
    pub const H3: TextStyle = TextStyle::new(16.0, 600.0).lh(22.0).tracking(-0.32);

    /// 14px / 21px weight 400, tracking `-0.01em` (default body copy).
    pub const BODY: TextStyle = TextStyle::new(14.0, 400.0).lh(21.0).tracking(-0.14);

    /// 14px / 21px weight 500, tracking `-0.01em` (emphasized body / base button).
    pub const BODY_MEDIUM: TextStyle = TextStyle::new(14.0, 500.0).lh(21.0).tracking(-0.14);

    /// 14px / 21px weight 600, tracking `-0.01em` (compact heading / brand wordmark).
    pub const BODY_SEMIBOLD: TextStyle = TextStyle::new(14.0, 600.0).lh(21.0).tracking(-0.14);

    /// 13px / 18.57px weight 400, tracking `-0.01em` (secondary UI & subtitles).
    pub const SECONDARY: TextStyle = TextStyle::new(13.0, 400.0).lh(18.57).tracking(-0.13);

    /// 13px / 18.57px weight 500, tracking `-0.01em` (nav labels & controls).
    pub const SECONDARY_MEDIUM: TextStyle = TextStyle::new(13.0, 500.0).lh(18.57).tracking(-0.13);

    /// 13px / 18.57px weight 600, tracking `-0.01em` (compact table/group title).
    pub const SECONDARY_SEMIBOLD: TextStyle = TextStyle::new(13.0, 600.0).lh(18.57).tracking(-0.13);

    /// 12px / 16px weight 400 (captions, metadata, helper copy).
    pub const CAPTION: TextStyle = TextStyle::new(12.0, 400.0).lh(16.0);

    /// 12px / 16px weight 500 (badges, pills, small buttons, KPI labels).
    pub const CAPTION_MEDIUM: TextStyle = TextStyle::new(12.0, 500.0).lh(16.0);

    /// 12px / 16px weight 600 (section overlines, dense table headers).
    pub const CAPTION_SEMIBOLD: TextStyle = TextStyle::new(12.0, 600.0).lh(16.0);

    /// 13px / 18.5px IBM Plex Mono weight 400 (endpoints, model IDs, keys, logs).
    pub const MONO: TextStyle = TextStyle::new(13.0, 400.0).mono().lh(18.5);

    /// 13px / 18.5px IBM Plex Mono weight 500 (highlighted identifiers).
    pub const MONO_MEDIUM: TextStyle = TextStyle::new(13.0, 500.0).mono().lh(18.5);

    /// 12px / 16px IBM Plex Mono weight 400 (dense logs, timestamps, tags).
    pub const MONO_SM: TextStyle = TextStyle::new(12.0, 400.0).mono().lh(16.0);
}

/// Emil Kowalski motion tokens & geometry helpers.
///
/// Rules enforced here:
/// - Critically damped springs (`bounce = 0.0`) by default — crisp, intentional, never wobbling.
/// - Exits are slightly faster than entrances (`*_EXIT < *`).
/// - Explicit `EASE_OUT` and `EASE_IN_OUT` cubic Béziers — NEVER `Easing::EXIT` (`ease-in`).
/// - Tactile press feedback uses subtle `PRESS_SCALE = 0.97`.
/// - Nested containers derive inner radii via `concentric_radius(outer, padding)`.
pub mod motion {
    use rune::{Anim, Curve, Easing, Spring};

    /// Zero-duration instant snap (used for sidebar/tab switching and immediate hover enter).
    pub const INSTANT: Anim = Anim::INSTANT;

    /// Tactile button/control press scale (`0.97` — perceptible, never cartoonish).
    pub const PRESS_SCALE: f32 = 0.97;

    /// Micro-control enter spring (critically damped: `duration = 0.18s, bounce = 0.0`).
    pub const SNAP: Spring = Spring::new(0.18, 0.0);

    /// Micro-control exit spring (faster than `SNAP`: `duration = 0.14s, bounce = 0.0`).
    #[allow(dead_code)]
    pub const SNAP_EXIT: Spring = Spring::new(0.14, 0.0);

    /// Card, popover, and dialog enter spring (`duration = 0.24s, bounce = 0.0`).
    pub const SETTLE: Spring = Spring::new(0.24, 0.0);

    /// Card, popover, and dialog exit spring (`duration = 0.18s, bounce = 0.0`).
    #[allow(dead_code)]
    pub const SETTLE_EXIT: Spring = Spring::new(0.18, 0.0);

    /// Drawer, inspector, and split-pane enter spring (`duration = 0.32s, bounce = 0.0`).
    pub const GLIDE: Spring = Spring::new(0.32, 0.0);

    /// Drawer, inspector, and split-pane exit spring (`duration = 0.24s, bounce = 0.0`).
    #[allow(dead_code)]
    pub const GLIDE_EXIT: Spring = Spring::new(0.24, 0.0);

    /// Emil's signature responsive ease-out curve `(0.23, 1.0, 0.32, 1.0)`.
    pub const EASE_OUT: Easing = Easing::cubic(0.23, 1.0, 0.32, 1.0);

    /// Emil's deliberate morph/reposition ease-in-out curve `(0.77, 0.0, 0.175, 1.0)`.
    pub const EASE_IN_OUT: Easing = Easing::cubic(0.77, 0.0, 0.175, 1.0);

    /// Vaul / iOS sheet & drawer curve `(0.32, 0.72, 0.0, 1.0)`.
    pub const EASE_DRAWER: Easing = Easing::cubic(0.32, 0.72, 0.0, 1.0);

    /// Snappy 100ms ease-out hover release curve (paired with `INSTANT` hover enter).
    pub const HOVER_EXIT: Curve = Curve::Tween {
        duration: 0.10,
        easing: EASE_OUT,
    };

    /// Crisp 160ms ease-out micro-transition for non-springable properties (opacity/color).
    pub const MICRO_TWEEN: Curve = Curve::Tween {
        duration: 0.16,
        easing: EASE_OUT,
    };

    /// Computes a geometrically concentric inner corner radius from `outer` and `padding`
    /// (`inner = max(outer - padding, 0.0)`), ensuring nested Kumo `LayerCard` and badge
    /// corners stay optically parallel.
    pub fn concentric_radius(outer: f32, padding: f32) -> f32 {
        (outer - padding).max(0.0)
    }
}

/// Returns a cached `&'static rune_kit::Kit` tailored to Cloudflare Kumo tokens and Emil
/// Kowalski's motion defaults for the requested appearance (`dark`) and current window blend mode.
pub fn kumo_kit(dark: bool) -> &'static Kit {
    static KITS: [[OnceLock<Kit>; 2]; 2] = [const { [const { OnceLock::new() }; 2] }; 2];
    let srgb = rune::theme::blends_srgb();
    KITS[dark as usize][srgb as usize]
        .get_or_init(|| rune::theme::with_blend(srgb, || build_kumo_kit(dark)))
}

fn build_kumo_kit(dark: bool) -> Kit {
    let t = kumo_tokens(dark);
    let base_kit = rune_theme_opencode::kit(dark).clone();
    let solve = |c: Color| rune::theme::for_blend(c, t.base);

    let hover_overlay = if dark {
        solve(Color::WHITE.alpha(0.06))
    } else {
        solve(Color::BLACK.alpha(0.04))
    };
    let pressed_overlay = if dark {
        solve(Color::WHITE.alpha(0.10))
    } else {
        solve(Color::BLACK.alpha(0.08))
    };
    let scrim = if dark {
        solve(Color::BLACK.alpha(0.64))
    } else {
        solve(Color::BLACK.alpha(0.36))
    };

    let state = |accent: Color, tint: Color, fg: Color| StateColors {
        bg: tint,
        fg,
        border: solve(accent.alpha(if dark { 0.30 } else { 0.22 })),
        icon: accent,
    };

    let palette = Palette {
        page: t.canvas,
        bg_base: t.base,
        bg_deep: t.recessed,
        layer_01: t.elevated,
        layer_02: t.base,
        layer_03: t.control,
        layer_04: t.overlay,
        bg_inverse: t.contrast,
        bg_contrast: t.contrast,
        bg_button_neutral: t.control,
        bg_icon_button_contrast: t.contrast,
        bg_accent: t.brand,
        submit_highlight: t.top_sheen,
        submit_hover: if dark {
            Color::WHITE.alpha(0.08)
        } else {
            Color::BLACK.alpha(0.08)
        },
        submit_fg: t.text_on_brand,
        submit_icon: t.text_on_brand,

        text_base: t.text_default,
        text_muted: t.text_subtle,
        text_faint: t.text_placeholder,
        text_inverse: t.text_inverse,
        text_contrast: t.text_on_brand,
        text_accent: t.text_link,

        icon_base: t.text_default,
        icon_muted: t.text_subtle,
        icon_faint: t.text_placeholder,
        icon_inverse: t.text_inverse,
        icon_contrast: t.text_on_brand,
        icon_accent: t.brand,

        border_muted: t.hairline,
        border_base: solve(t.line),
        border_strong: t.interact,
        border_focus: t.brand,

        hover: hover_overlay,
        pressed: pressed_overlay,
        contrast_hover: Color::WHITE.alpha(0.12),
        contrast_pressed: Color::WHITE.alpha(0.18),
        scrim,
        depth_top: t.top_sheen,
        depth_bottom: Color::BLACK.alpha(if dark { 0.24 } else { 0.08 }),
        white: Color::WHITE,
        black: Color::BLACK,
        knob: if dark {
            Color::srgb(0xd4d4d4)
        } else {
            Color::WHITE
        },
        knob_on: Color::WHITE,

        success: state(t.success, t.success_tint, t.success_text),
        warning: state(t.warning, t.warning_tint, t.warning_text),
        danger: state(t.danger, t.danger_tint, t.danger_text),
        info: state(t.info, t.info_tint, t.info_text),

        surface_base: t.base,
        surface_weak: t.recessed,
        surface_hover: t.tint,
        surface_raised: t.control,
        surface_raised_base: t.elevated,
        surface_raised_hover: t.fill_hover,
        surface_float: t.overlay,
        surface_disabled: t.recessed,
        border_weak: t.hairline,
        border_hover: t.interact,
        border_active: t.brand,
        border_disabled: t.hairline,
        text_strong: t.text_strong,
        text_weak: t.text_subtle,
        text_invert_strong: t.text_inverse,
        icon_weaker: t.text_placeholder,
        std_border: solve(t.line),
        std_icon: t.text_default,
        std_icon_invert: t.text_inverse,
        std_icon_strong: t.text_strong,
        std_text: t.text_default,
    };

    let ring_shadow = Shadow {
        spread: 0.5,
        color: solve(t.shadow_edge),
        ..Shadow::default()
    };
    let drop_sm = Shadow {
        y: 1.0,
        blur: 2.0,
        color: solve(t.shadow_ambient),
        ..Shadow::default()
    };
    let drop_md = Shadow {
        y: 4.0,
        blur: 12.0,
        color: solve(t.shadow_drop),
        ..Shadow::default()
    };
    let drop_lg = Shadow {
        y: 10.0,
        blur: 24.0,
        color: solve(t.shadow_drop),
        ..Shadow::default()
    };

    let mut elevation = Elevation::default().with_input(vec![
        Shadow {
            spread: 0.5,
            color: solve(t.line),
            ..Shadow::default()
        },
        drop_sm,
    ]);
    elevation.raised = vec![ring_shadow, drop_sm];
    elevation.floating = vec![ring_shadow, drop_sm, drop_md];
    elevation.overlay = vec![ring_shadow, drop_md, drop_lg];
    elevation.button_neutral = vec![ring_shadow, drop_sm];
    elevation.button_contrast = vec![
        Shadow {
            y: 1.0,
            color: t.top_sheen,
            inset: true,
            ..Shadow::default()
        },
        ring_shadow,
        drop_sm,
    ];
    elevation.elements = vec![ring_shadow, drop_sm];
    elevation.switch_off = vec![Shadow {
        spread: 0.5,
        color: solve(t.line),
        inset: true,
        ..Shadow::default()
    }];
    elevation.switch_on = vec![Shadow {
        spread: 0.5,
        color: solve(t.brand_ring),
        inset: true,
        ..Shadow::default()
    }];
    elevation.md = vec![ring_shadow, drop_md];
    elevation.knob = vec![drop_sm];

    let kit_ty = Type {
        ui: ty::SECONDARY,
        ui_medium: ty::SECONDARY_MEDIUM,
        ui_compact: TextStyle::new(13.0, 400.0).lh(16.0).tracking(-0.13),
        small: ty::CAPTION,
        small_medium: ty::CAPTION_MEDIUM,
        body: ty::BODY,
        body_medium: ty::BODY_MEDIUM,
        text_small: ty::SECONDARY,
        text_small_medium: ty::SECONDARY_MEDIUM,
        text_xsmall: ty::CAPTION,
        text_xsmall_medium: ty::CAPTION_MEDIUM,
        mono: ty::MONO_SM,
    };

    let kit_motion = Motion {
        control: motion::SNAP,
        overlay: motion::SETTLE,
        disclosure: motion::GLIDE,
        hover: None,
        press: None,
    }
    .hover_motion(motion::INSTANT, motion::HOVER_EXIT)
    .press_motion(motion::INSTANT, motion::SNAP);

    let roles = TextRoles {
        meta: Some(t.text_subtle),
        link: Some(t.text_link),
        code: Some(t.text_default),
        added: Some(t.success),
        removed: Some(t.danger),
        error: Some(t.danger_text),
    };

    Kit {
        dark,
        c: palette,
        elevation,
        ty: kit_ty,
        radius: Radius {
            xs: 4.0,
            sm: 6.0,
            md: 8.0,
            lg: 12.0,
            xl: 16.0,
        },
        motion: kit_motion,
        blend_over: Some(t.base),
        roles,
        ..base_kit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_and_dark_tokens_match_exact_kumo_palette() {
        let light = kumo_tokens(false);
        assert!(!light.dark);
        assert_eq!(light.canvas, Color::srgb(0xfbfbfb));
        assert_eq!(light.elevated, Color::srgb(0xf8f8f8));
        assert_eq!(light.recessed, Color::srgb(0xf3f3f3));
        assert_eq!(light.base, Color::srgb(0xffffff));
        assert_eq!(light.control, Color::srgb(0xffffff));
        assert_eq!(light.tint, Color::srgb(0xf5f5f5));
        assert_eq!(light.fill, Color::srgb(0xe5e5e5));
        assert_eq!(light.contrast, Color::srgb(0x060606));
        assert_eq!(light.brand, Color::srgb(0x056dff));
        assert_eq!(light.brand_hover, Color::srgb(0x1447e6));
        assert_eq!(light.brand_orange, Color::srgb(0xf6821f));
        assert_eq!(light.hairline, Color::srgb(0xe9e9e9));
        assert_eq!(light.text_default, Color::srgb(0x171717));
        assert_eq!(light.text_strong, Color::srgb(0x0a0a0a));
        assert_eq!(light.text_subtle, Color::srgb(0x737373));
        assert_eq!(light.text_placeholder, Color::srgb(0xa1a1a1));
        assert_eq!(light.success, Color::srgb(0x009966));
        assert_eq!(light.success_tint, Color::srgb(0xebfdf1));
        assert_eq!(light.warning, Color::srgb(0xfa8900));
        assert_eq!(light.warning_tint, Color::srgb(0xfffaea));
        assert_eq!(light.danger, Color::srgb(0xfb2c36));
        assert_eq!(light.danger_tint, Color::srgb(0xfff3f3));
        assert_eq!(light.info, Color::srgb(0x2b7fff));
        assert_eq!(light.info_tint, Color::srgb(0xeff6ff));
        assert_eq!(light.chart[0], Color::srgb(0x4290f0));
        assert_eq!(light.chart[1], Color::srgb(0xf5b647));
        assert_eq!(light.chart[5], Color::srgb(0xd37536));

        let dark = kumo_tokens(true);
        assert!(dark.dark);
        assert_eq!(dark.canvas, Color::srgb(0x030303));
        assert_eq!(dark.elevated, Color::srgb(0x060606));
        assert_eq!(dark.recessed, Color::srgb(0x0b0b0b));
        assert_eq!(dark.base, Color::srgb(0x0f0f0f));
        assert_eq!(dark.control, Color::srgb(0x171717));
        assert_eq!(dark.overlay, Color::srgb(0x262626));
        assert_eq!(dark.contrast, Color::srgb(0xfafafa));
        assert_eq!(dark.brand, Color::srgb(0x045ede));
        assert_eq!(dark.brand_hover, Color::srgb(0x1447e6));
        assert_eq!(dark.brand_orange, Color::srgb(0xf6821f));
        assert_eq!(dark.line, Color::srgb(0x333333));
        assert_eq!(dark.hairline, Color::srgb(0x262626));
        assert_eq!(dark.text_default, Color::srgb(0xf5f5f5));
        assert_eq!(dark.text_strong, Color::srgb(0xfafafa));
        assert_eq!(dark.text_subtle, Color::srgb(0xa1a1a1));
        assert_eq!(dark.text_placeholder, Color::srgb(0x737373));
        assert_eq!(dark.success, Color::srgb(0x00d492));
        assert_eq!(dark.success_tint, Color::srgb(0x0e1d15));
        assert_eq!(dark.warning, Color::srgb(0xdb6809));
        assert_eq!(dark.warning_tint, Color::srgb(0x2a1c09));
        assert_eq!(dark.danger, Color::srgb(0xe7000b));
        assert_eq!(dark.danger_tint, Color::srgb(0x260c0d));
        assert_eq!(dark.info, Color::srgb(0x2b7fff));
        assert_eq!(dark.info_tint, Color::srgb(0x12182b));
        assert_eq!(dark.chart[1], Color::srgb(0xeeb720));
    }

    #[test]
    fn kumo_kit_is_cached_and_respects_kumo_typography_and_motion() {
        for dark in [false, true] {
            let k1 = kumo_kit(dark);
            let k2 = kumo_kit(dark);
            assert!(std::ptr::eq(k1, k2));
            assert_eq!(k1.dark, dark);

            let t = kumo_tokens(dark);
            assert_eq!(k1.c.page, t.canvas);
            assert_eq!(k1.c.bg_base, t.base);
            assert_eq!(k1.c.bg_accent, t.brand);
            assert_eq!(k1.motion.control.bounce, 0.0);
            assert_eq!(k1.motion.overlay.bounce, 0.0);
            assert_eq!(k1.motion.disclosure.bounce, 0.0);
            assert_eq!(k1.radius.md, 8.0);
            assert_eq!(k1.radius.lg, 12.0);
        }
    }

    #[test]
    fn type_scale_never_uses_weight_700_and_tabular_sets_tnum() {
        let styles = [
            ty::DISPLAY,
            ty::H1,
            ty::H2,
            ty::H3,
            ty::BODY,
            ty::BODY_MEDIUM,
            ty::BODY_SEMIBOLD,
            ty::SECONDARY,
            ty::SECONDARY_MEDIUM,
            ty::SECONDARY_SEMIBOLD,
            ty::CAPTION,
            ty::CAPTION_MEDIUM,
            ty::CAPTION_SEMIBOLD,
            ty::MONO,
            ty::MONO_MEDIUM,
            ty::MONO_SM,
        ];
        for s in styles {
            assert!(
                s.weight == 400.0 || s.weight == 500.0 || s.weight == 600.0,
                "Kumo only uses weights 400/500/600, found {}",
                s.weight
            );
        }

        let tnum = tabular(ty::H1);
        assert_eq!(tnum.features, "'tnum' 1");
        assert_eq!(tnum.size, 24.0);
        assert_eq!(tnum.weight, 600.0);
    }

    #[test]
    fn motion_constants_obey_emil_kowalski_laws() {
        assert_eq!(motion::SNAP.bounce, 0.0);
        assert_eq!(motion::SNAP_EXIT.bounce, 0.0);
        assert_eq!(motion::SETTLE.bounce, 0.0);
        assert_eq!(motion::SETTLE_EXIT.bounce, 0.0);
        assert_eq!(motion::GLIDE.bounce, 0.0);
        assert_eq!(motion::GLIDE_EXIT.bounce, 0.0);

        // Exits must be crisper than entrances.
        const {
            assert!(motion::SNAP_EXIT.duration < motion::SNAP.duration);
            assert!(motion::SETTLE_EXIT.duration < motion::SETTLE.duration);
            assert!(motion::GLIDE_EXIT.duration < motion::GLIDE.duration);
        }

        // Subtle tactile press scale.
        assert!((motion::PRESS_SCALE - 0.97).abs() < f32::EPSILON);

        // Concentric corner geometry.
        assert_eq!(motion::concentric_radius(12.0, 4.0), 8.0);
        assert_eq!(motion::concentric_radius(8.0, 12.0), 0.0);
    }
}
