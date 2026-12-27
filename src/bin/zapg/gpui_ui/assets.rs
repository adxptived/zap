//! Embedded monochrome SVG icon assets (`AssetSource`).

use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

pub struct ZapAssets;

const ICONS: &[(&str, &[u8])] = &[
    ("folder.png", include_bytes!("../assets/folder.png")),
    ("icons/history.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M3 11a9 9 0 1 1 2 7M3 5v6h6M12 7v5l4 2"/></svg>"#),
    ("icons/broom.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M21 3l-8 8M8 12l3-3 5 5-3 3M8 12c-1 2-3 3-6 3 3 4 7 6 14 6l-3-4zM7 19l2-2"/></svg>"#),
    ("icons/shortcuts.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="3" width="7.5" height="7.5" rx="1.8"/><rect x="13.5" y="3" width="7.5" height="7.5" rx="1.8"/><rect x="3" y="13.5" width="7.5" height="7.5" rx="1.8"/><rect x="13.5" y="13.5" width="7.5" height="7.5" rx="1.8"/></svg>"#),
    ("icons/treemap.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="3" width="10" height="18" rx="2"/><rect x="15" y="3" width="6" height="8" rx="1.5"/><rect x="15" y="13" width="6" height="8" rx="1.5"/></svg>"#),
    ("icons/tree.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M6 4v13a2 2 0 0 0 2 2h3M6 11h5"/><rect x="12" y="3" width="8" height="4" rx="1"/><rect x="12" y="9" width="8" height="4" rx="1"/><rect x="12" y="17" width="8" height="4" rx="1"/></svg>"#),
    ("icons/package.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3 4 7.5v9L12 21l8-4.5v-9L12 3ZM12 12l8-4.5M12 12v9M12 12 4 7.5"/></svg>"#),
    ("icons/windows.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M3 5.5 10.5 4.5v6.5H3V5.5ZM12.5 4.2 21 3v8h-8.5V4.2ZM3 13h7.5v6.5L3 18.5V13ZM12.5 13H21v8l-8.5-1.2V13Z"/></svg>"#),
    ("icons/globe.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M3.6 9h16.8M3.6 15h16.8M12 3a13.5 13.5 0 0 0 0 18M12 3a13.5 13.5 0 0 1 0 18"/></svg>"#),
    ("icons/drive.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M4 13h16v5a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2v-5ZM5.5 13l2-7A2 2 0 0 1 9.4 4.5h5.2A2 2 0 0 1 16.5 6l2 7"/><circle cx="8" cy="16.5" r="1"/><circle cx="12" cy="16.5" r="1"/></svg>"#),
    ("icons/monitor.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="12" rx="2"/><path d="M8 20h8M12 16v4"/></svg>"#),
    ("icons/gpu.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="6" y="6" width="12" height="12" rx="2"/><path d="M9 2v4M15 2v4M9 18v4M15 18v4M2 9h4M2 15h4M18 9h4M18 15h4"/></svg>"#),
    ("icons/search.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><circle cx="11" cy="11" r="7"/><path d="m20 20-3.8-3.8"/></svg>"#),
    ("icons/sun.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="4"/><path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4"/></svg>"#),
    ("icons/moon.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M20 15A8 8 0 1 1 9 4a6.5 6.5 0 0 0 11 11Z"/></svg>"#),
    ("icons/keyboard.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="5" width="20" height="14" rx="2.5"/><path d="M6 9h.01M10 9h.01M14 9h.01M18 9h.01M6 13h.01M18 13h.01M9 15h6"/></svg>"#),
    ("icons/filter.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M3 5h18l-7 8v5l-4 2v-7L3 5Z"/></svg>"#),
    ("icons/pause.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="6" y="4" width="4" height="16" rx="1"/><rect x="14" y="4" width="4" height="16" rx="1"/></svg>"#),
    ("icons/play.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M7 5v14l12-7L7 5Z"/></svg>"#),
    ("icons/drop-back.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="86" viewBox="0 0 120 86" fill="currentColor"><path d="M26 24q0-6 6-6h17l8 6h31q6 0 6 6v34H26Z"/><path d="M10 44h6m-3-3v6M102 17h9m-4.5-4.5v9" stroke="currentColor" stroke-width="2" stroke-linecap="round"/></svg>"#),
    ("icons/drop-paper.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="86" viewBox="0 0 120 86" fill="currentColor"><rect x="44" y="7" width="39" height="49" rx="4" transform="rotate(9 63 30)"/></svg>"#),
    ("icons/drop-lines.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="86" viewBox="0 0 120 86" fill="currentColor"><g fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" transform="rotate(9 63 30)"><rect x="44" y="7" width="39" height="49" rx="4"/><path d="M52 16h22m-22 6h17m-17 6h20"/></g></svg>"#),
    ("icons/drop-front.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="86" viewBox="0 0 120 86" fill="currentColor"><path d="M20 39q-1-6 5-6h70q6 0 5 6l-5 30q-1 7-8 7H33q-7 0-8-7Z"/></svg>"#),
    ("icons/drop-mark.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="86" viewBox="0 0 120 86" fill="currentColor"><path d="M63 41 49 57h10l-2 11 14-17H61Z"/></svg>"#),
    ("icons/external.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M14 4h6v6M20 4 10 14M10 5H5a1 1 0 0 0-1 1v13a1 1 0 0 0 1 1h13a1 1 0 0 0 1-1v-5"/></svg>"#),
    ("icons/refresh.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M20 10a8 8 0 0 0-14-3L4 10m0-6v6h6m-6 4a8 8 0 0 0 14 3l2-3m0 6v-6h-6"/></svg>"#),
    ("icons/download.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3v12m-5-5 5 5 5-5M4 16v4h16v-4"/></svg>"#),
    ("icons/quiet.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M11 4 5 9H2v6h3l6 5ZM16 10l5 5m0-5-5 5"/></svg>"#),
    ("icons/auto.svg", br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M4 7h4m4 0h8M4 17h8m4 0h4M8 5h4v4H8zM12 15h4v4h-4z"/></svg>"#),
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
