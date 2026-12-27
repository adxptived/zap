//! sRGB tokens independent of the GPU host so both appearance variants can be checked headlessly.
#[derive(Clone, Copy)]
pub struct Surface {
    pub base: u32,
    pub card: u32,
    pub hover: u32,
    pub selected: u32,
    pub text: u32,
    pub secondary: u32,
    pub muted: u32,
    pub danger: u32,
    pub warning: u32,
    pub success: u32,
    pub positive: u32,
}
pub const DARK: Surface = Surface {
    base: 0x191A1D,
    card: 0x232428,
    hover: 0x2C2D31,
    selected: 0x35363B,
    text: 0xF6F6F7,
    secondary: 0xCACBD0,
    muted: 0xB1B2B9,
    danger: 0xFFACA0,
    warning: 0x321D1D,
    success: 0xBBCDE2,
    positive: 0x262C32,
};
pub const LIGHT: Surface = Surface {
    base: 0xF4F4F5,
    card: 0xFFFFFF,
    hover: 0xE9E9EC,
    selected: 0xE1E2E6,
    text: 0x111520,
    secondary: 0x465063,
    muted: 0x4E586B,
    danger: 0x9E261B,
    warning: 0xFDECE9,
    success: 0x324E69,
    positive: 0xE3ECF7,
};
/// Matte silver on graphite, reversed for light surfaces.
pub const SILVER: u32 = 0xECEDEF;
pub const GRAPHITE: u32 = 0x25262A;
// The supplied reference swatch is a comparison point, not the default
// button fill. Secondary actions use the current appearance's surface.
#[cfg(test)]
const REFERENCE_NEUTRAL: u32 = 0x515151;

#[cfg(test)]
mod tests {
    use super::*;
    fn luminance(color: u32) -> f64 {
        let lin = |shift: u32| {
            let v = ((color >> shift) & 255) as f64 / 255.;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(16) + 0.7152 * lin(8) + 0.0722 * lin(0)
    }
    fn readable(fg: u32, bg: u32) {
        let (a, b) = (luminance(fg), luminance(bg));
        let contrast = (a.max(b) + 0.05) / (a.min(b) + 0.05);
        assert!(contrast >= 4.5, "{fg:06x} / {bg:06x}: {contrast}");
    }
    #[test]
    fn dark_and_light_text_pairs_and_fills() {
        for p in [DARK, LIGHT] {
            for bg in [p.base, p.card, p.hover, p.selected] {
                for fg in [p.text, p.secondary, p.muted, p.success, p.danger] {
                    readable(fg, bg)
                }
            }
            readable(p.success, p.positive);
            readable(p.danger, p.warning);
        }
        readable(SILVER, GRAPHITE);
        readable(0xFFFFFF, REFERENCE_NEUTRAL);
    }
}
