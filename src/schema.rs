//! Machine-readable CLI schema manifest (`--schema`), embedded AI-agent skill
//! guide (`--print-skill`), and deterministic preview plan digesting
//! (`--expect-plan`).

use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// Embedded AI-agent skill guide (`docs/SKILL.md`).
pub const SKILL_MD: &str = include_str!("../docs/SKILL.md");

const FNV1A_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV1A_PRIME: u64 = 0x0000_0100_0000_01b3;

fn fnv1a_update(mut hash: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(FNV1A_PRIME);
    }
    hash
}

fn normalize_path_for_digest(path: &Path) -> String {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut text = abs.to_string_lossy().replace('\\', "/");
    // Strip trailing slashes while preserving root forms like "/" or "C:/".
    while text.len() > 1 && text.ends_with('/') {
        if text.len() == 3 && text.as_bytes()[1] == b':' {
            break;
        }
        text.pop();
    }
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

/// Compute a deterministic 16-hex-char FNV-1a 64-bit digest over the sorted,
/// normalized target paths plus deletion mode and effective options.
pub fn compute_plan_digest(
    paths: &[PathBuf],
    mode: &str,
    contents_only: bool,
    prune_empty: bool,
    filter_summary: &str,
) -> String {
    let mut normalized: Vec<String> = paths.iter().map(|p| normalize_path_for_digest(p)).collect();
    normalized.sort();
    normalized.dedup();

    let mut hash = FNV1A_OFFSET_BASIS;
    hash = fnv1a_update(hash, b"zap-plan-v1\0");
    hash = fnv1a_update(hash, mode.as_bytes());
    hash = fnv1a_update(
        hash,
        &[0, u8::from(contents_only), u8::from(prune_empty), 0],
    );
    hash = fnv1a_update(hash, filter_summary.as_bytes());
    hash = fnv1a_update(hash, &[0]);
    for item in &normalized {
        hash = fnv1a_update(hash, item.as_bytes());
        hash = fnv1a_update(hash, &[0]);
    }
    format!("{hash:016x}")
}

#[allow(clippy::too_many_arguments)]
fn flag_spec(
    name: &str,
    aliases: &[&str],
    kind: &str,
    default: Value,
    group: &str,
    description: &str,
    conflicts_with: &[&str],
    requires: &[&str],
) -> Value {
    json!({
        "name": name,
        "aliases": aliases,
        "kind": kind,
        "default": default,
        "group": group,
        "description": description,
        "conflicts_with": conflicts_with,
        "requires": requires,
    })
}

/// Return a compact, machine-readable JSON manifest describing Zap's CLI
/// flags, subcommands, exit codes, and JSON output documents.
pub fn cli_schema_json() -> Value {
    let flags = vec![
        flag_spec(
            "--dry-run",
            &["-n"],
            "bool",
            json!(false),
            "safety",
            "Preview what would be deleted without removing anything.",
            &[],
            &[],
        ),
        flag_spec(
            "--yes",
            &["-y", "--force"],
            "bool",
            json!(false),
            "safety",
            "Delete without interactive confirmation.",
            &[],
            &[],
        ),
        flag_spec(
            "--recycle",
            &[],
            "bool",
            json!(false),
            "mode",
            "Move targets to the Windows Recycle Bin instead of permanent deletion.",
            &[
                "--shred",
                "--only-empty",
                "--contents-only",
                "--include",
                "--exclude",
                "--min-size",
                "--max-size",
                "--older-than",
                "--newer-than",
            ],
            &[],
        ),
        flag_spec(
            "--shred",
            &[],
            "bool",
            json!(false),
            "mode",
            "Overwrite file contents with random data before unlinking.",
            &["--recycle"],
            &[],
        ),
        flag_spec(
            "--shred-passes",
            &[],
            "integer",
            json!(3),
            "mode",
            "Number of overwrite passes for --shred (clamped to 1..=35).",
            &["--recycle"],
            &["--shred"],
        ),
        flag_spec(
            "--only-empty",
            &[],
            "bool",
            json!(false),
            "mode",
            "Only delete directories that are already empty.",
            &[
                "--recycle",
                "--contents-only",
                "--include",
                "--exclude",
                "--min-size",
                "--max-size",
                "--older-than",
                "--newer-than",
            ],
            &[],
        ),
        flag_spec(
            "--contents-only",
            &[],
            "bool",
            json!(false),
            "mode",
            "Delete contents inside target directories while keeping the root directories.",
            &["--recycle", "--only-empty"],
            &[],
        ),
        flag_spec(
            "--prune-empty",
            &[],
            "bool",
            json!(false),
            "mode",
            "Remove subdirectories that become empty after filtered deletion.",
            &["--recycle"],
            &[],
        ),
        flag_spec(
            "--instant-vacate",
            &[],
            "bool",
            json!(false),
            "mode",
            "Rename target aside first so the original path is vacated immediately.",
            &["--recycle"],
            &[],
        ),
        flag_spec(
            "--quarantine",
            &[],
            "bool",
            json!(false),
            "mode",
            "Move targets into a staging quarantine folder instead of immediate deletion.",
            &["--shred"],
            &[],
        ),
        flag_spec(
            "--git-ignored",
            &[],
            "bool",
            json!(false),
            "filter",
            "Restrict deletion to git-ignored files inside target repositories.",
            &["--recycle"],
            &[],
        ),
        flag_spec(
            "--keep-secrets",
            &[],
            "bool",
            json!(false),
            "safety",
            "Automatically exclude common secret and credential files.",
            &[],
            &[],
        ),
        flag_spec(
            "--recipe",
            &[],
            "string",
            json!(null),
            "mode",
            "Apply a built-in cleanup recipe (e.g. rust, node, python, dotnet).",
            &[],
            &[],
        ),
        flag_spec(
            "--schedule-reboot",
            &[],
            "bool",
            json!(false),
            "mode",
            "Schedule locked Windows files for removal on next reboot.",
            &["--recycle"],
            &[],
        ),
        flag_spec(
            "--include",
            &[],
            "glob",
            json!([]),
            "filter",
            "Only delete entries matching one of the given glob patterns (repeatable).",
            &["--recycle", "--only-empty"],
            &[],
        ),
        flag_spec(
            "--exclude",
            &[],
            "glob",
            json!([]),
            "filter",
            "Skip entries matching any of the given glob patterns (repeatable).",
            &["--recycle", "--only-empty"],
            &[],
        ),
        flag_spec(
            "--min-size",
            &[],
            "size",
            json!(null),
            "filter",
            "Only delete files at least this size (bytes or K/M/G/T suffix).",
            &["--recycle", "--only-empty"],
            &[],
        ),
        flag_spec(
            "--max-size",
            &[],
            "size",
            json!(null),
            "filter",
            "Only delete files at most this size (bytes or K/M/G/T suffix).",
            &["--recycle", "--only-empty"],
            &[],
        ),
        flag_spec(
            "--older-than",
            &[],
            "duration_or_rfc3339",
            json!(null),
            "filter",
            "Only delete entries modified before the given age (e.g. 30d) or RFC 3339 timestamp.",
            &["--recycle", "--only-empty"],
            &[],
        ),
        flag_spec(
            "--newer-than",
            &[],
            "duration_or_rfc3339",
            json!(null),
            "filter",
            "Only delete entries modified after the given age (e.g. 7d) or RFC 3339 timestamp.",
            &["--recycle", "--only-empty"],
            &[],
        ),
        flag_spec(
            "--max-files",
            &[],
            "integer",
            json!(null),
            "safety",
            "Refuse deletion if preview file count exceeds this limit.",
            &[],
            &[],
        ),
        flag_spec(
            "--max-bytes",
            &[],
            "size",
            json!(null),
            "safety",
            "Refuse deletion if preview byte total exceeds this limit.",
            &[],
            &[],
        ),
        flag_spec(
            "--expect-plan",
            &[],
            "string",
            json!(null),
            "safety",
            "Require the computed 16-hex plan_digest to match before executing.",
            &[],
            &["--yes"],
        ),
        flag_spec(
            "--max-errors",
            &[],
            "integer",
            json!(null),
            "safety",
            "Abort execution once this many per-path errors occur.",
            &[],
            &[],
        ),
        flag_spec(
            "--summary-only",
            &[],
            "bool",
            json!(false),
            "output",
            "Emit only aggregate counts without per-path details.",
            &[],
            &[],
        ),
        flag_spec(
            "--json",
            &[],
            "bool",
            json!(false),
            "output",
            "Emit a single JSON document on stdout (requires --dry-run, --yes, or --journal).",
            &["--batch"],
            &[],
        ),
        flag_spec(
            "--json-stream",
            &[],
            "bool",
            json!(false),
            "output",
            "Emit newline-delimited JSON progress and result events on stdout.",
            &["--batch"],
            &[],
        ),
        flag_spec(
            "--paths-json",
            &[],
            "string",
            json!(null),
            "automation",
            "Read target paths from a JSON array string or file.",
            &["--stdin0"],
            &[],
        ),
        flag_spec(
            "--stdin0",
            &[],
            "bool",
            json!(false),
            "automation",
            "Read NUL-terminated paths from redirected stdin.",
            &["--batch", "--paths-json"],
            &[],
        ),
        flag_spec(
            "--schema",
            &[],
            "bool",
            json!(false),
            "info",
            "Print this CLI JSON schema manifest to stdout and exit.",
            &[],
            &[],
        ),
        flag_spec(
            "--print-skill",
            &[],
            "bool",
            json!(false),
            "info",
            "Print the embedded AI-agent SKILL.md guide to stdout and exit.",
            &[],
            &[],
        ),
        flag_spec(
            "--mcp",
            &[],
            "bool",
            json!(false),
            "automation",
            "Start the MCP JSON-RPC 2.0 server over stdio.",
            &[],
            &[],
        ),
        flag_spec(
            "--completions",
            &[],
            "enum(powershell|bash|zsh|fish)",
            json!(null),
            "info",
            "Print a shell completion script to stdout and exit.",
            &[],
            &[],
        ),
        flag_spec(
            "--interactive",
            &[],
            "bool",
            json!(false),
            "mode",
            "Interactively select targets before deletion.",
            &["--json"],
            &[],
        ),
        flag_spec(
            "--threads",
            &["-j"],
            "integer",
            json!(null),
            "performance",
            "Override the parallel worker thread count.",
            &[],
            &[],
        ),
        flag_spec(
            "--impact",
            &[],
            "enum(low|balanced|fast)",
            json!("balanced"),
            "performance",
            "System I/O and CPU impact profile.",
            &[],
            &[],
        ),
        flag_spec(
            "--journal",
            &[],
            "optional_integer",
            json!(20),
            "info",
            "Display the most recent N operation journal entries and exit.",
            &[],
            &[],
        ),
        flag_spec(
            "--no-journal",
            &[],
            "bool",
            json!(false),
            "output",
            "Skip recording this run in the operation journal.",
            &[],
            &[],
        ),
        flag_spec(
            "--quiet",
            &["-q"],
            "bool",
            json!(false),
            "output",
            "Suppress human-readable output except errors.",
            &[],
            &[],
        ),
        flag_spec(
            "--silent",
            &[],
            "bool",
            json!(false),
            "output",
            "Suppress progress bars and summaries.",
            &[],
            &[],
        ),
        flag_spec(
            "--color",
            &[],
            "enum(auto|always|never)",
            json!("auto"),
            "output",
            "Control ANSI color output.",
            &[],
            &[],
        ),
        flag_spec(
            "--no-color",
            &[],
            "bool",
            json!(false),
            "output",
            "Alias for --color never.",
            &[],
            &[],
        ),
        flag_spec(
            "--help",
            &["-h"],
            "bool",
            json!(false),
            "info",
            "Print usage help and exit.",
            &[],
            &[],
        ),
        flag_spec(
            "--version",
            &["-V"],
            "bool",
            json!(false),
            "info",
            "Print version information and exit.",
            &[],
            &[],
        ),
    ];

    json!({
        "schema_version": 1,
        "tool": "zap",
        "version": env!("CARGO_PKG_VERSION"),
        "flags": flags,
        "subcommands": [
            {
                "name": "sweep",
                "description": "Scan a directory tree for marker-verified developer build artifacts (target, node_modules, bin/obj, .venv, __pycache__, .next, .nuxt, .gradle, dist, DerivedData).",
                "args": ["<root>"],
                "flags": ["--min-age", "--kind", "--max-depth", "--sort", "--json", "--dry-run", "--yes"]
            }
        ],
        "exit_codes": [
            {
                "code": 0,
                "name": "success",
                "meaning": "All targets succeeded or preview completed cleanly with no refusals.",
                "action": "Proceed or report completion."
            },
            {
                "code": 1,
                "name": "failure",
                "meaning": "One or more paths failed during deletion or preview scanning.",
                "action": "Inspect per-path error_code, retryable, hint, and locked_by before retrying."
            },
            {
                "code": 2,
                "name": "invalid_input",
                "meaning": "Invalid arguments, conflicting flags, or --expect-plan digest mismatch.",
                "action": "Fix CLI flags or re-run --dry-run to obtain a fresh plan_digest."
            },
            {
                "code": 3,
                "name": "refused",
                "meaning": "Safety guard refused the operation (protected path, root, overlapping roots, or --max-files/--max-bytes exceeded).",
                "action": "Do not retry blindly; remove refused paths or narrow the target scope."
            },
            {
                "code": 4,
                "name": "cancelled",
                "meaning": "Operation was interrupted by signal or user cancellation.",
                "action": "Audit --journal and re-preview remaining paths before retrying."
            }
        ],
        "documents": {
            "preview": {
                "mode": "preview",
                "description": "Dry-run preview document emitted by `zap --json --dry-run`.",
                "fields": ["version", "mode", "exit_code", "plan_digest", "would_refuse", "refused_paths", "preview_errors", "results", "total"]
            },
            "run": {
                "mode": "execute",
                "description": "Execution summary document emitted by `zap --json --yes`.",
                "fields": ["version", "mode", "exit_code", "plan_digest", "results", "total"]
            },
            "journal": {
                "mode": "journal",
                "description": "Audit log document emitted by `zap --json --journal [N]`.",
                "fields": ["version", "mode", "exit_code", "journal", "entries"]
            },
            "sweep": {
                "mode": "sweep",
                "description": "Developer artifact scan report emitted by `zap sweep --json <root>`.",
                "fields": ["root", "candidates", "total_bytes", "total_files", "skipped_dirs"]
            },
            "error": {
                "mode": "error",
                "description": "Top-level error document emitted when CLI validation or safety refusal aborts before execution.",
                "fields": ["version", "mode", "exit_code", "error", "results"]
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_md_is_embedded_and_contains_key_guidance() {
        assert!(!SKILL_MD.trim().is_empty());
        assert!(SKILL_MD.contains("--dry-run"));
        assert!(SKILL_MD.contains("--expect-plan"));
        assert!(SKILL_MD.contains("--journal"));
    }

    #[test]
    fn cli_schema_json_has_expected_structure() {
        let schema = cli_schema_json();
        assert_eq!(schema["schema_version"], 1);
        assert_eq!(schema["tool"], "zap");
        assert_eq!(schema["version"], env!("CARGO_PKG_VERSION"));

        let flags = schema["flags"].as_array().expect("flags array");
        assert!(flags.len() >= 30);
        for flag in flags {
            assert!(flag["name"].is_string());
            assert!(flag["aliases"].is_array());
            assert!(flag["kind"].is_string());
            assert!(flag["group"].is_string());
            assert!(flag["description"].is_string());
            assert!(flag["conflicts_with"].is_array());
            assert!(flag["requires"].is_array());
        }

        let subcommands = schema["subcommands"].as_array().expect("subcommands array");
        assert!(subcommands.iter().any(|s| s["name"] == "sweep"));

        let exit_codes = schema["exit_codes"].as_array().expect("exit_codes array");
        assert_eq!(exit_codes.len(), 5);
        for code in 0..=4 {
            assert!(exit_codes.iter().any(|e| e["code"] == code));
        }

        let docs = schema["documents"].as_object().expect("documents object");
        for key in ["preview", "run", "journal", "sweep", "error"] {
            assert!(docs.contains_key(key), "missing document spec `{key}`");
        }
    }

    #[test]
    fn compute_plan_digest_is_deterministic_and_sensitive() {
        let a = PathBuf::from("alpha/one");
        let b = PathBuf::from("beta/two");

        let d1 = compute_plan_digest(&[a.clone(), b.clone()], "delete", false, false, "");
        let d2 = compute_plan_digest(&[b.clone(), a.clone()], "delete", false, false, "");
        assert_eq!(d1.len(), 16);
        assert!(d1.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(d1, d2, "digest must be order-independent");

        let d_mode = compute_plan_digest(&[a.clone(), b.clone()], "recycle", false, false, "");
        assert_ne!(d1, d_mode, "digest must change with mode");

        let d_contents = compute_plan_digest(&[a.clone(), b.clone()], "delete", true, false, "");
        assert_ne!(d1, d_contents, "digest must change with contents_only");

        let d_prune = compute_plan_digest(&[a.clone(), b.clone()], "delete", false, true, "");
        assert_ne!(d1, d_prune, "digest must change with prune_empty");

        let d_filter =
            compute_plan_digest(&[a.clone(), b], "delete", false, false, "include=*.log");
        assert_ne!(d1, d_filter, "digest must change with filter_summary");

        let d_path = compute_plan_digest(&[a], "delete", false, false, "");
        assert_ne!(d1, d_path, "digest must change when paths change");
    }
}
