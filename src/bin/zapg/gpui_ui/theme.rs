//! Stealth Mono design tokens for the GPUI frontend.

use gpui::{px, rgb, rgba, Global, Hsla, Pixels, SharedString};

#[derive(Clone)]
pub struct Theme {
    pub bg_base: Hsla,
    pub bg_surface: Hsla,
    pub bg_hover: Hsla,
    pub bg_active: Hsla,
    pub border_subtle: Hsla,
    pub border_strong: Hsla,
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,
    pub accent_bg: Hsla,
    pub accent_fg: Hsla,
    pub danger: Hsla,
    pub danger_soft: Hsla,
    pub success: Hsla,
    pub success_soft: Hsla,
    pub radius_sm: Pixels,
    pub radius_md: Pixels,
    pub radius_lg: Pixels,
    pub font_sans: SharedString,
    pub font_mono: SharedString,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            bg_base: rgb(0x09090B).into(),
            bg_surface: rgb(0x111114).into(),
            bg_hover: rgb(0x18181B).into(),
            bg_active: rgb(0x202025).into(),
            border_subtle: rgba(0xFFFFFF14).into(),
            border_strong: rgba(0xFFFFFF2E).into(),
            text_primary: rgb(0xFAFAFA).into(),
            text_secondary: rgb(0xA1A1AA).into(),
            text_muted: rgb(0x71717A).into(),
            accent_bg: rgb(0xFAFAFA).into(),
            accent_fg: rgb(0x09090B).into(),
            danger: rgb(0xEF4444).into(),
            danger_soft: rgba(0xEF44441F).into(),
            success: rgb(0x22C55E).into(),
            success_soft: rgba(0x22C55E24).into(),
            radius_sm: px(6.),
            radius_md: px(8.),
            radius_lg: px(10.),
            font_sans: SharedString::from("Segoe UI Variable"),
            font_mono: SharedString::from("Cascadia Mono"),
        }
    }
}

impl Global for Theme {}
