//! Embedded monochrome SVG icon assets (`AssetSource`).

use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

pub struct ZapAssets;

const ICONS: &[(&str, &[u8])] = &[
    ("icons/drop-back.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="86" viewBox="0 0 120 86" fill="currentColor"><path d="M26 24q0-6 6-6h17l8 6h31q6 0 6 6v34H26Z"/><path d="M10 44h6m-3-3v6M102 17h9m-4.5-4.5v9" stroke="currentColor" stroke-width="2" stroke-linecap="round"/></svg>"#),
    ("icons/drop-paper.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="86" viewBox="0 0 120 86" fill="currentColor"><rect x="44" y="7" width="39" height="49" rx="4" transform="rotate(9 63 30)"/></svg>"#),
    ("icons/drop-lines.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="86" viewBox="0 0 120 86" fill="currentColor"><g fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" transform="rotate(9 63 30)"><rect x="44" y="7" width="39" height="49" rx="4"/><path d="M52 16h22m-22 6h17m-17 6h20"/></g></svg>"#),
    ("icons/drop-front.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="86" viewBox="0 0 120 86" fill="currentColor"><path d="M20 39q-1-6 5-6h70q6 0 5 6l-5 30q-1 7-8 7H33q-7 0-8-7Z"/></svg>"#),
    ("icons/drop-mark.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="86" viewBox="0 0 120 86" fill="currentColor"><path d="M63 41 49 57h10l-2 11 14-17H61Z"/></svg>"#),
    ("icons/copy.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="8" y="8" width="12" height="13" rx="2"/><path d="M15 5V4q0-1-1-1H5Q3 3 3 5v10q0 1 1 1h1"/></svg>"#),
    ("icons/next.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="m9 6 6 6-6 6"/></svg>"#),
    ("icons/report.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="4" y="4" width="16" height="16" rx="3"/><path d="M8 9h8M8 13h8M8 17h4"/></svg>"#),
    ("icons/upload.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M12 15V3m-5 5 5-5 5 5M4 14v4q0 2 2 2h12q2 0 2-2v-4"/></svg>"#),
    ("icons/clipboard.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="8" y="2" width="8" height="5" rx="1.5"/><path d="M7 4H6Q4 4 4 6v13q0 2 2 2h12q2 0 2-2V6q0-2-2-2h-1M8 12h8m-8 4h5"/></svg>"#),
    ("icons/path.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M4 7V4h16v3m-8-3v16m-4 0h8"/></svg>"#),
    ("icons/locked.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="4" y="10" width="16" height="11" rx="3"/><path d="M7 10V8a5 5 0 0 1 10 0v2m-5 4v3"/></svg>"#),
    ("icons/files.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M7 3h9l4 4v9a2 2 0 0 1-2 2H9a2 2 0 0 1-2-2zM15 3v5h5M4 7v12q0 2 2 2h10"/></svg>"#),
    ("icons/eye.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M2 12S5 5 12 5s10 7 10 7-3 7-10 7S2 12 2 12Z"/><circle cx="12" cy="12" r="3"/></svg>"#),
    ("icons/info.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M12 11v5m0-9v.2"/></svg>"#),
    ("icons/zap.svg", include_bytes!("../assets/icons/zap.svg")),
    (
        "icons/settings.svg",
        include_bytes!("../assets/icons/settings.svg"),
    ),
    (
        "icons/arrow-left.svg",
        include_bytes!("../assets/icons/arrow-left.svg"),
    ),
    ("icons/file.svg", include_bytes!("../assets/icons/file.svg")),
    (
        "icons/folder.svg",
        include_bytes!("../assets/icons/folder.svg"),
    ),
    (
        "icons/trash.svg",
        include_bytes!("../assets/icons/trash.svg"),
    ),
    (
        "icons/shield.svg",
        include_bytes!("../assets/icons/shield.svg"),
    ),
    (
        "icons/flame.svg",
        include_bytes!("../assets/icons/flame.svg"),
    ),
    ("icons/x.svg", include_bytes!("../assets/icons/x.svg")),
    (
        "icons/check.svg",
        include_bytes!("../assets/icons/check.svg"),
    ),
    (
        "icons/minus.svg",
        include_bytes!("../assets/icons/minus.svg"),
    ),
    ("icons/plus.svg", include_bytes!("../assets/icons/plus.svg")),
    (
        "icons/chevron-down.svg",
        include_bytes!("../assets/icons/chevron-down.svg"),
    ),
    (
        "icons/alert-triangle.svg",
        include_bytes!("../assets/icons/alert-triangle.svg"),
    ),
    (
        "icons/minimize.svg",
        include_bytes!("../assets/icons/minimize.svg"),
    ),
];

impl AssetSource for ZapAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(ICONS
            .iter()
            .find(|(name, _)| *name == path)
            .map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(ICONS
            .iter()
            .filter(|(name, _)| name.starts_with(path))
            .map(|(name, _)| SharedString::from(*name))
            .collect())
    }
}
