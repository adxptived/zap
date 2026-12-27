//! Zap matte design tokens for the GPUI frontend.

use super::controls::palette::{DARK, GRAPHITE, LIGHT, SILVER};
use gpui::{px, rgb, rgba, Global, Hsla, Pixels, SharedString, WindowAppearance};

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

impl Theme {
    pub fn resolve(pref: zap::settings::ThemePreference, appearance: WindowAppearance) -> Self {
        let dark = match pref {
            zap::settings::ThemePreference::Light => false,
            zap::settings::ThemePreference::Dark => true,
            zap::settings::ThemePreference::System => matches!(
                appearance,
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            ),
        };
        Self::from_dark(dark)
    }

    pub fn from_appearance(appearance: WindowAppearance) -> Self {
        Self::resolve(zap::settings::ThemePreference::System, appearance)
    }

    fn from_dark(dark: bool) -> Self {
        let s = if dark { DARK } else { LIGHT };
        Self {
            bg_base: rgb(s.base).into(),
            bg_surface: rgb(s.card).into(),
            bg_hover: rgb(s.hover).into(),
            bg_active: rgb(s.selected).into(),
            border_subtle: rgba(if dark { 0xC8D8F018 } else { 0x1A24381E }).into(),
            border_strong: rgba(if dark { 0xC8D8F036 } else { 0x1A24384A }).into(),
            text_primary: rgb(s.text).into(),
            text_secondary: rgb(s.secondary).into(),
            text_muted: rgb(s.muted).into(),
            accent_bg: rgb(if dark { SILVER } else { GRAPHITE }).into(),
            accent_fg: rgb(if dark { GRAPHITE } else { SILVER }).into(),
            danger: rgb(s.danger).into(),
            danger_soft: rgb(s.warning).into(),
            success: rgb(s.success).into(),
            success_soft: rgb(s.positive).into(),
            radius_sm: px(6.),
            radius_md: px(8.),
            radius_lg: px(25.),
            font_sans: SharedString::from("Segoe UI Variable"),
            font_mono: SharedString::from("Cascadia Mono"),
        }
    }
}

impl Global for Theme {}
