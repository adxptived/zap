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
    base: 0x101114,
    card: 0x1A1C20,
    hover: 0x252830,
    selected: 0x30333B,
    text: 0xF6F5F1,
    secondary: 0xC1C4CC,
    muted: 0xA2A7B2,
    danger: 0xFFB6A4,
    warning: 0x342421,
    success: 0xB3DBD1,
    positive: 0x243335,
};
pub const LIGHT: Surface = Surface {
    base: 0xF1F2F6,
    card: 0xFFFFFF,
    hover: 0xEFF0F4,
    selected: 0xE9EBF1,
    text: 0x191B25,
    secondary: 0x505565,
    muted: 0x505565,
    danger: 0x922E1B,
    warning: 0xFCEAE5,
    success: 0x186358,
    positive: 0xE0F0EB,
};
pub const LAVENDER: [u32; 2] = [0x868DD2, 0x9095D5];
pub const LAVENDER_TEXT: u32 = 0x101114;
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
        for bg in LAVENDER {
            readable(LAVENDER_TEXT, bg)
        }
        readable(0xFFFFFF, REFERENCE_NEUTRAL);
    }
}
