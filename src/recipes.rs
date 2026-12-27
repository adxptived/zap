//! Named cleanup recipes persisted in a human-editable INI file.
//!
//! Recipes live at `%APPDATA%\zap\recipes.ini` on Windows and
//! `~/.config/zap/recipes.ini` on Unix. Parsing is intentionally tolerant of
//! unknown keys and malformed lines so a broken entry never blocks deletion.

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Maximum recipes file size accepted on load (1 MiB).
const MAX_RECIPES_BYTES: u64 = 1024 * 1024;

/// Deletion mode configured for a [`CleanupRecipe`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum RecipeMode {
    #[default]
    Delete,
    Recycle,
    Shred,
}

impl RecipeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Delete => "delete",
            Self::Recycle => "recycle",
            Self::Shred => "shred",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "delete" => Some(Self::Delete),
            "recycle" => Some(Self::Recycle),
            "shred" => Some(Self::Shred),
            _ => None,
        }
    }
}

/// A named, reusable cleanup definition.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct CleanupRecipe {
    pub name: String,
    pub paths: Vec<PathBuf>,
    pub mode: RecipeMode,
    pub contents_only: bool,
    pub prune_empty: bool,
    pub older_than: Option<String>,
    pub newer_than: Option<String>,
    pub min_size: Option<String>,
    pub max_size: Option<String>,
    pub includes: Vec<String>,
    pub excludes: Vec<String>,
    pub pinned: bool,
}

/// Default location of the user's `recipes.ini` file.
pub fn recipes_file_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .map(|base| PathBuf::from(base).join("zap").join("recipes.ini"))
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(|home| {
                PathBuf::from(home)
                    .join(".config")
                    .join("zap")
                    .join("recipes.ini")
            })
    }
}

/// Safely expands `%VAR%` (Windows-style), `$VAR` / `${VAR}` (Unix-style), and
/// leading `~` home references. Unknown or unset variables are preserved
/// literally.
pub fn expand_env_vars(raw: &str) -> String {
    let mut input = raw.to_string();

    // Expand leading `~` when standalone or followed by a path separator.
    if input == "~" || input.starts_with("~/") || input.starts_with("~\\") {
        let home = std::env::var("HOME")
            .ok()
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var("USERPROFILE").ok().filter(|v| !v.is_empty()));
        if let Some(home) = home {
            let rest = &input[1..];
            input = format!("{home}{rest}");
        }
    }

    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;

    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                if let Some(end_rel) = input[i + 1..].find('%') {
                    let var_name = &input[i + 1..i + 1 + end_rel];
                    if !var_name.is_empty() && is_valid_win_var_name(var_name) {
                        if let Ok(val) = std::env::var(var_name) {
                            out.push_str(&val);
                            i += end_rel + 2;
                            continue;
                        }
                    }
                    out.push('%');
                    i += 1;
                } else {
                    out.push('%');
                    i += 1;
                }
            }
            b'$' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'{' {
                    if let Some(end_rel) = input[i + 2..].find('}') {
                        let var_name = &input[i + 2..i + 2 + end_rel];
                        if !var_name.is_empty() && is_valid_unix_var_name(var_name) {
                            if let Ok(val) = std::env::var(var_name) {
                                out.push_str(&val);
                                i += end_rel + 3;
                                continue;
                            }
                        }
                    }
                    out.push('$');
                    i += 1;
                } else if i + 1 < bytes.len() && is_unix_var_start(bytes[i + 1]) {
                    let start = i + 1;
                    let mut end = start + 1;
                    while end < bytes.len() && is_unix_var_continue(bytes[end]) {
                        end += 1;
                    }
                    let var_name = &input[start..end];
                    if let Ok(val) = std::env::var(var_name) {
                        out.push_str(&val);
                    } else {
                        out.push_str(&input[i..end]);
                    }
                    i = end;
                } else {
                    out.push('$');
                    i += 1;
                }
            }
            _ => {
                if let Some(ch) = input[i..].chars().next() {
                    out.push(ch);
                    i += ch.len_utf8();
                } else {
                    break;
                }
            }
        }
    }

    out
}

fn is_valid_win_var_name(name: &str) -> bool {
    name.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'(' | b')' | b'-' | b'.'))
}

fn is_unix_var_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_unix_var_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_valid_unix_var_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    match bytes.next() {
        Some(first) if is_unix_var_start(first) => bytes.all(is_unix_var_continue),
        _ => false,
    }
}

fn parse_bool(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// Parse recipes from an INI string containing `[recipe.<name>]` sections.
///
/// Unknown sections, unknown keys, and malformed lines are silently ignored.
pub fn parse_recipes_str(content: &str) -> Vec<CleanupRecipe> {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut recipes = Vec::new();
    let mut current: Option<CleanupRecipe> = None;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }

        if line.starts_with('[') && line.ends_with(']') {
            if let Some(finished) = current.take() {
                recipes.push(finished);
            }
            let header = line[1..line.len() - 1].trim();
            if let Some(rest) = header
                .strip_prefix("recipe.")
                .or_else(|| header.strip_prefix("RECIPE."))
            {
                let name = rest.trim();
                if !name.is_empty() {
                    current = Some(CleanupRecipe {
                        name: name.to_string(),
                        ..CleanupRecipe::default()
                    });
                }
            }
            continue;
        }

        let Some(recipe) = current.as_mut() else {
            continue;
        };

        let Some((raw_key, raw_val)) = line.split_once('=') else {
            continue;
        };
        let key = raw_key.trim().to_ascii_lowercase();
        let val = raw_val.trim();

        match key.as_str() {
            "path" => {
                if !val.is_empty() {
                    recipe.paths.push(PathBuf::from(expand_env_vars(val)));
                }
            }
            "mode" => {
                if let Some(mode) = RecipeMode::parse(val) {
                    recipe.mode = mode;
                }
            }
            "contents_only" => {
                if let Some(flag) = parse_bool(val) {
                    recipe.contents_only = flag;
                }
            }
            "prune_empty" => {
                if let Some(flag) = parse_bool(val) {
                    recipe.prune_empty = flag;
                }
            }
            "older_than" => {
                recipe.older_than = (!val.is_empty()).then(|| val.to_string());
            }
            "newer_than" => {
                recipe.newer_than = (!val.is_empty()).then(|| val.to_string());
            }
            "min_size" => {
                recipe.min_size = (!val.is_empty()).then(|| val.to_string());
            }
            "max_size" => {
                recipe.max_size = (!val.is_empty()).then(|| val.to_string());
            }
            "include" => {
                if !val.is_empty() {
                    recipe.includes.push(val.to_string());
                }
            }
            "exclude" => {
                if !val.is_empty() {
                    recipe.excludes.push(val.to_string());
                }
            }
            "pinned" => {
                if let Some(flag) = parse_bool(val) {
                    recipe.pinned = flag;
                }
            }
            _ => {}
        }
    }

    if let Some(finished) = current {
        recipes.push(finished);
    }

    recipes
}

fn sanitize_single_line(raw: &str) -> String {
    raw.chars()
        .filter(|&c| c != '\r' && c != '\n')
        .collect::<String>()
}

/// Format recipes as a human-editable INI document.
pub fn format_recipes_str(recipes: &[CleanupRecipe]) -> String {
    let mut out = String::new();
    let mut first = true;

    for recipe in recipes {
        let name = sanitize_single_line(recipe.name.trim());
        if name.is_empty() {
            continue;
        }
        if !first {
            out.push('\n');
        }
        first = false;

        let _ = writeln!(out, "[recipe.{name}]");
        for path in &recipe.paths {
            let p = sanitize_single_line(&path.to_string_lossy());
            if !p.is_empty() {
                let _ = writeln!(out, "path = {p}");
            }
        }
        let _ = writeln!(out, "mode = {}", recipe.mode.as_str());
        if recipe.contents_only {
            let _ = writeln!(out, "contents_only = true");
        }
        if recipe.prune_empty {
            let _ = writeln!(out, "prune_empty = true");
        }
        if let Some(v) = &recipe.older_than {
            let s = sanitize_single_line(v.trim());
            if !s.is_empty() {
                let _ = writeln!(out, "older_than = {s}");
            }
        }
        if let Some(v) = &recipe.newer_than {
            let s = sanitize_single_line(v.trim());
            if !s.is_empty() {
                let _ = writeln!(out, "newer_than = {s}");
            }
        }
        if let Some(v) = &recipe.min_size {
            let s = sanitize_single_line(v.trim());
            if !s.is_empty() {
                let _ = writeln!(out, "min_size = {s}");
            }
        }
        if let Some(v) = &recipe.max_size {
            let s = sanitize_single_line(v.trim());
            if !s.is_empty() {
                let _ = writeln!(out, "max_size = {s}");
            }
        }
        for inc in &recipe.includes {
            let s = sanitize_single_line(inc.trim());
            if !s.is_empty() {
                let _ = writeln!(out, "include = {s}");
            }
        }
        for exc in &recipe.excludes {
            let s = sanitize_single_line(exc.trim());
            if !s.is_empty() {
                let _ = writeln!(out, "exclude = {s}");
            }
        }
        if recipe.pinned {
            let _ = writeln!(out, "pinned = true");
        }
    }

    out
}

/// Load recipes from the default user recipes file, returning an empty list if
/// missing or unreadable.
pub fn load_recipes() -> Vec<CleanupRecipe> {
    recipes_file_path()
        .map(|path| load_recipes_from(&path))
        .unwrap_or_default()
}

/// Load recipes from an explicit path, returning an empty list if missing,
/// oversized, symlinked, or unreadable.
pub fn load_recipes_from(path: &Path) -> Vec<CleanupRecipe> {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return Vec::new();
    };
    if crate::instant_vacate::is_reparse_or_symlink(&meta)
        || !meta.is_file()
        || meta.len() > MAX_RECIPES_BYTES
    {
        return Vec::new();
    }
    let Ok(content) = fs::read_to_string(path) else {
        return Vec::new();
    };
    parse_recipes_str(&content)
}

/// Save recipes atomically to `path`, creating parent directories as needed.
pub fn save_recipes_to(path: &Path, recipes: &[CleanupRecipe]) -> io::Result<()> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if crate::instant_vacate::is_reparse_or_symlink(&meta) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "recipes path is a symlink or reparse point",
            ));
        }
    }

    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }

    let formatted = format_recipes_str(recipes);
    let mut tmp_os = path.as_os_str().to_os_string();
    tmp_os.push(format!(".{:016x}.tmp", rand::random::<u64>()));
    let tmp_path = PathBuf::from(tmp_os);

    if let Err(err) = fs::write(&tmp_path, formatted.as_bytes()) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    Ok(())
}

/// Find a recipe by name (case-insensitive) in the default recipes file.
pub fn find_recipe(name: &str) -> Option<CleanupRecipe> {
    load_recipes()
        .into_iter()
        .find(|r| r.name.eq_ignore_ascii_case(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_recipes_file(label: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("zap-recipes-{label}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.join("recipes.ini")
    }

    #[test]
    fn parse_recipe_temp_section() {
        let ini = r#"
# User cleanup recipes
[recipe.temp]
path = /tmp/cache
path = /var/tmp/logs
mode = recycle
contents_only = true
prune_empty = yes
older_than = 7d
newer_than = 1h
min_size = 1MB
max_size = 500MB
include = *.tmp
include = *.log
exclude = keep.log
pinned = true
"#;
        let recipes = parse_recipes_str(ini);
        assert_eq!(recipes.len(), 1);
        let r = &recipes[0];
        assert_eq!(r.name, "temp");
        assert_eq!(
            r.paths,
            vec![PathBuf::from("/tmp/cache"), PathBuf::from("/var/tmp/logs")]
        );
        assert_eq!(r.mode, RecipeMode::Recycle);
        assert!(r.contents_only);
        assert!(r.prune_empty);
        assert_eq!(r.older_than.as_deref(), Some("7d"));
        assert_eq!(r.newer_than.as_deref(), Some("1h"));
        assert_eq!(r.min_size.as_deref(), Some("1MB"));
        assert_eq!(r.max_size.as_deref(), Some("500MB"));
        assert_eq!(r.includes, vec!["*.tmp", "*.log"]);
        assert_eq!(r.excludes, vec!["keep.log"]);
        assert!(r.pinned);
    }

    #[test]
    fn expand_env_vars_handles_percent_dollar_tilde_and_missing() {
        // Pick an env var guaranteed to exist on both Windows and Unix.
        let path_val = std::env::var("PATH").unwrap_or_default();
        if !path_val.is_empty() {
            assert_eq!(expand_env_vars("%PATH%/sub"), format!("{path_val}/sub"));
            assert_eq!(expand_env_vars("$PATH/sub"), format!("{path_val}/sub"));
            assert_eq!(expand_env_vars("${PATH}/sub"), format!("{path_val}/sub"));
        }

        // Unknown vars stay intact.
        assert_eq!(
            expand_env_vars("%ZAP_DEFINITELY_UNSET_VAR_12345%/x"),
            "%ZAP_DEFINITELY_UNSET_VAR_12345%/x"
        );
        assert_eq!(
            expand_env_vars("$ZAP_DEFINITELY_UNSET_VAR_12345/x"),
            "$ZAP_DEFINITELY_UNSET_VAR_12345/x"
        );

        // Leading tilde expands if HOME or USERPROFILE is set.
        if let Some(home) = std::env::var("HOME")
            .ok()
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var("USERPROFILE").ok().filter(|v| !v.is_empty()))
        {
            assert_eq!(expand_env_vars("~/Downloads"), format!("{home}/Downloads"));
        }
    }

    #[test]
    fn round_trip_save_and_load() {
        let file = temp_recipes_file("roundtrip");
        let original = vec![
            CleanupRecipe {
                name: "build-artifacts".to_string(),
                paths: vec![
                    PathBuf::from("C:/work/target"),
                    PathBuf::from("C:/work/dist"),
                ],
                mode: RecipeMode::Delete,
                contents_only: true,
                prune_empty: false,
                older_than: Some("14d".to_string()),
                newer_than: None,
                min_size: Some("10KB".to_string()),
                max_size: None,
                includes: vec!["*.pdb".to_string(), "*.o".to_string()],
                excludes: vec!["important.pdb".to_string()],
                pinned: true,
            },
            CleanupRecipe {
                name: "secrets-shred".to_string(),
                paths: vec![PathBuf::from("/tmp/scratch")],
                mode: RecipeMode::Shred,
                contents_only: false,
                prune_empty: true,
                older_than: None,
                newer_than: None,
                min_size: None,
                max_size: Some("100MB".to_string()),
                includes: Vec::new(),
                excludes: Vec::new(),
                pinned: false,
            },
        ];

        save_recipes_to(&file, &original).unwrap();
        let loaded = load_recipes_from(&file);
        assert_eq!(loaded, original);

        let _ = fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn malformed_lines_and_unknown_sections_are_tolerated() {
        let ini = r#"
orphan_key = ignored
not even a key value line
[unknown_section]
path = /should/be/ignored
[recipe.]
path = /empty/name/ignored
[recipe.valid]
broken line without equals
unknown_key = whatever
mode = invalid_mode_value
contents_only = maybe
pinned = 1
path = /clean/me
"#;
        let recipes = parse_recipes_str(ini);
        assert_eq!(recipes.len(), 1);
        assert_eq!(recipes[0].name, "valid");
        assert_eq!(recipes[0].mode, RecipeMode::Delete);
        assert!(!recipes[0].contents_only);
        assert!(recipes[0].pinned);
        assert_eq!(recipes[0].paths, vec![PathBuf::from("/clean/me")]);
    }

    #[test]
    fn load_recipes_from_missing_file_returns_empty() {
        let missing = std::env::temp_dir().join("zap-definitely-missing-recipes-999999.ini");
        assert!(load_recipes_from(&missing).is_empty());
    }
}
