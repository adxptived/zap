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
    base: 0x0E1015,
    card: 0x161A22,
    hover: 0x202632,
    selected: 0x2A3242,
    text: 0xF2F5FA,
    secondary: 0xBDC6D6,
    muted: 0x9BA6BA,
    danger: 0xFFACA0,
    warning: 0x321D1D,
    success: 0x9EC5E8,
    positive: 0x1B2938,
};
pub const LIGHT: Surface = Surface {
    base: 0xEEF1F6,
    card: 0xFFFFFF,
    hover: 0xE5EAF2,
    selected: 0xDCE3EE,
    text: 0x111520,
    secondary: 0x465063,
    muted: 0x4E586B,
    danger: 0x9E261B,
    warning: 0xFDECE9,
    success: 0x1D4E89,
    positive: 0xE3ECF7,
};
/// Brushed chrome-silver to cool steel-blue gradient matching the Zap lightning icon.
pub const LAVENDER: [u32; 2] = [0xC8D6E8, 0x9BB4D4];
pub const LAVENDER_TEXT: u32 = 0x0D1016;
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
