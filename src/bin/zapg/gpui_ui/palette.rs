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
    base: 0x0B0D12,
    card: 0x131720,
    hover: 0x1C2230,
    selected: 0x242D40,
    text: 0xF4F6FA,
    secondary: 0xB8C2D4,
    muted: 0x94A0B8,
    danger: 0xFF9E92,
    warning: 0x2F171A,
    success: 0x7EC4FF,
    positive: 0x13263D,
};
pub const LIGHT: Surface = Surface {
    base: 0xF1F4F9,
    card: 0xFFFFFF,
    hover: 0xE6ECF5,
    selected: 0xDCE5F2,
    text: 0x0F141F,
    secondary: 0x424D61,
    muted: 0x4E5A70,
    danger: 0xA82319,
    warning: 0xFDECEB,
    success: 0x1B52A6,
    positive: 0xE3EEFD,
};
/// Luminous cobalt-blue gradient with crisp white foreground (WCAG AA >= 4.9).
pub const LAVENDER: [u32; 2] = [0x2D6AE0, 0x1D54C4];
pub const LAVENDER_TEXT: u32 = 0xFFFFFF;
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
