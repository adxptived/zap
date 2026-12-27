//! Zero-dependency Model Context Protocol (MCP) stdio server (`zap --mcp`).
//!
//! Reads newline-delimited JSON-RPC 2.0 requests from stdin and writes JSON-RPC
//! responses to stdout. Dispatches strictly typed tools directly to Zap's
//! deletion, sweep, and journal APIs while enforcing all safety guards.

use serde_json::{json, Value};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::delete::{DeleteOptions, DeleteOutcome, PreviewMode};
use crate::failure_report::Reason;
use crate::filter::FilterConfig;
use crate::journal::{JournalAction, PathOutcome};
use crate::sweep::{SweepOptions, SweepSort};

const PROTOCOL_VERSION: &str = "2024-11-05";
const DEFAULT_JOURNAL_LIMIT: usize = 20;
const MAX_JOURNAL_LIMIT: usize = 10_000;

/// Run the MCP JSON-RPC 2.0 server over stdin/stdout until EOF.
pub fn run_mcp_stdio() -> i32 {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut writer = stdout.lock();
    let mut line = String::new();

    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => return 0,
            Ok(_) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let response = match serde_json::from_str::<Value>(trimmed) {
                    Ok(req) => handle_mcp_request(&req),
                    Err(err) => Some(jsonrpc_error(
                        Value::Null,
                        -32700,
                        format!("parse error: {err}"),
                    )),
                };
                if let Some(resp) = response {
                    let serialized = match serde_json::to_string(&resp) {
                        Ok(s) => s,
                        Err(_) => return 1,
                    };
                    if writeln!(writer, "{serialized}").is_err() || writer.flush().is_err() {
                        return 1;
                    }
                }
            }
            Err(_) => return 1,
        }
    }
}

/// Handle a single JSON-RPC 2.0 MCP request. Returns `None` for notifications
/// that do not expect a response.
pub fn handle_mcp_request(req: &Value) -> Option<Value> {
    let id = req.get("id").cloned();
    let Some(method) = req.get("method").and_then(Value::as_str) else {
        return id.map(|req_id| jsonrpc_error(req_id, -32600, "invalid request: missing method"));
    };

    match method {
        "notifications/initialized" => None,
        "initialize" => {
            let req_id = id.unwrap_or(Value::Null);
            Some(jsonrpc_ok(
                req_id,
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "serverInfo": {
                        "name": "zap",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                    "capabilities": {
                        "tools": {},
                    },
                }),
            ))
        }
        "ping" => id.map(|req_id| jsonrpc_ok(req_id, json!({}))),
        "tools/list" => {
            let req_id = id.unwrap_or(Value::Null);
            Some(jsonrpc_ok(req_id, json!({ "tools": tool_definitions() })))
        }
        "tools/call" => {
            let req_id = id.unwrap_or(Value::Null);
            let params = req.get("params").unwrap_or(&Value::Null);
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Some(jsonrpc_error(
                    req_id,
                    -32602,
                    "invalid params: missing tool name",
                ));
            };
            let args = params.get("arguments").unwrap_or(&Value::Null);
            let result = match name {
                "zap_preview" => call_zap_preview(args),
                "zap_delete" => call_zap_delete(args),
                "zap_sweep_scan" => call_zap_sweep_scan(args),
                "zap_journal" => call_zap_journal(args),
                other => {
                    return Some(jsonrpc_error(
                        req_id,
                        -32602,
                        format!("unknown tool: {other}"),
                    ));
                }
            };
            Some(jsonrpc_ok(req_id, result))
        }
        other => {
            id.map(|req_id| jsonrpc_error(req_id, -32601, format!("method not found: {other}")))
        }
    }
}

fn jsonrpc_ok(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn jsonrpc_error(id: Value, code: i32, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into(),
        },
    })
}

fn tool_ok(payload: Value) -> Value {
    json!({
        "content": [
            {
                "type": "text",
                "text": serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_owned()),
            }
        ],
        "isError": false,
    })
}

fn tool_err(payload: Value) -> Value {
    json!({
        "content": [
            {
                "type": "text",
                "text": serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_owned()),
            }
        ],
        "isError": true,
    })
}

fn filter_properties() -> serde_json::Map<String, Value> {
    let mut map = serde_json::Map::new();
    map.insert(
        "include".to_owned(),
        json!({
            "type": "array",
            "items": { "type": "string" },
            "description": "Only match entries matching one of these glob patterns."
        }),
    );
    map.insert(
        "exclude".to_owned(),
        json!({
            "type": "array",
            "items": { "type": "string" },
            "description": "Skip entries matching any of these glob patterns."
        }),
    );
    map.insert(
        "min_size".to_owned(),
        json!({
            "description": "Minimum file size in bytes (integer or string like '10MB')."
        }),
    );
    map.insert(
        "max_size".to_owned(),
        json!({
            "description": "Maximum file size in bytes (integer or string like '100MB')."
        }),
    );
    map.insert(
        "older_than".to_owned(),
        json!({
            "type": "string",
            "description": "Only match entries older than age (e.g. '30d') or RFC 3339 timestamp."
        }),
    );
    map.insert(
        "newer_than".to_owned(),
        json!({
            "type": "string",
            "description": "Only match entries newer than age (e.g. '7d') or RFC 3339 timestamp."
        }),
    );
    map
}

fn tool_definitions() -> Value {
    let mut preview_props = serde_json::Map::new();
    preview_props.insert(
        "paths".to_owned(),
        json!({
            "type": "array",
            "items": { "type": "string" },
            "minItems": 1,
            "description": "Target file or directory paths to preview."
        }),
    );
    preview_props.insert(
        "recycle".to_owned(),
        json!({ "type": "boolean", "default": false, "description": "Preview Recycle Bin mode." }),
    );
    preview_props.insert(
        "only_empty".to_owned(),
        json!({ "type": "boolean", "default": false, "description": "Preview --only-empty mode." }),
    );
    preview_props.insert(
        "contents_only".to_owned(),
        json!({ "type": "boolean", "default": false, "description": "Preview --contents-only mode." }),
    );
    preview_props.insert(
        "prune_empty".to_owned(),
        json!({ "type": "boolean", "default": false, "description": "Include prune_empty in plan_digest." }),
    );
    preview_props.extend(filter_properties());

    let mut delete_props = serde_json::Map::new();
    delete_props.insert(
        "paths".to_owned(),
        json!({
            "type": "array",
            "items": { "type": "string" },
            "minItems": 1,
            "description": "Target file or directory paths to delete."
        }),
    );
    delete_props.insert(
        "mode".to_owned(),
        json!({
            "type": "string",
            "enum": ["delete", "recycle", "shred"],
            "default": "delete",
            "description": "Deletion mode."
        }),
    );
    delete_props.insert(
        "contents_only".to_owned(),
        json!({ "type": "boolean", "default": false, "description": "Delete directory contents while keeping the root directory." }),
    );
    delete_props.insert(
        "prune_empty".to_owned(),
        json!({ "type": "boolean", "default": false, "description": "Remove directories left empty after filtered deletion." }),
    );
    delete_props.insert(
        "max_files".to_owned(),
        json!({ "type": "integer", "minimum": 0, "description": "Refuse deletion if preview file count exceeds this limit." }),
    );
    delete_props.insert(
        "max_bytes".to_owned(),
        json!({ "description": "Refuse deletion if preview byte total exceeds this limit (integer or size string like '100MB')." }),
    );
    delete_props.insert(
        "expect_plan".to_owned(),
        json!({ "type": "string", "description": "16-hex plan_digest from zap_preview; deletion aborts if it does not match." }),
    );
    delete_props.extend(filter_properties());

    json!([
        {
            "name": "zap_preview",
            "description": "Read-only preview of what deleting the given paths would remove, including safety refusals, stats, and a deterministic plan_digest.",
            "inputSchema": {
                "type": "object",
                "properties": preview_props,
                "required": ["paths"],
                "additionalProperties": false
            }
        },
        {
            "name": "zap_delete",
            "description": "Delete, recycle, or shred target paths while enforcing protected-path refusals, optional expect_plan verification, and max_files/max_bytes limits.",
            "inputSchema": {
                "type": "object",
                "properties": delete_props,
                "required": ["paths"],
                "additionalProperties": false
            }
        },
        {
            "name": "zap_sweep_scan",
            "description": "Read-only scan for marker-verified developer build artifacts (target, node_modules, bin/obj, .venv, __pycache__, .next, .nuxt, .gradle, dist, DerivedData).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "root": {
                        "type": "string",
                        "description": "Root directory to scan."
                    },
                    "min_age_days": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Only return projects untouched for at least this many days."
                    },
                    "kinds": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional allow-list of artifact kinds (e.g. rust-target, node-modules)."
                    },
                    "sort": {
                        "type": "string",
                        "enum": ["size", "age", "path"],
                        "default": "size",
                        "description": "Sort order for candidates."
                    },
                    "max_depth": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional maximum directory depth relative to root."
                    }
                },
                "required": ["root"],
                "additionalProperties": false
            }
        },
        {
            "name": "zap_journal",
            "description": "Read-only query of the most recent Zap operation journal entries.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 10000,
                        "default": 20,
                        "description": "Maximum number of recent journal entries to return."
                    }
                },
                "additionalProperties": false
            }
        }
    ])
}

fn parse_paths_arg(args: &Value) -> Result<Vec<PathBuf>, String> {
    let arr = args
        .get("paths")
        .and_then(Value::as_array)
        .ok_or_else(|| "paths must be a non-empty array of strings".to_owned())?;
    if arr.is_empty() {
        return Err("paths must not be empty".to_owned());
    }
    let mut paths = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "each path must be a non-empty string".to_owned())?;
        paths.push(PathBuf::from(s));
    }
    crate::path_utils::dedup_paths(&mut paths);
    crate::path_utils::reject_overlapping_roots(&paths).map_err(|e| e.to_string())?;
    Ok(paths)
}

fn parse_byte_size_str(s: &str) -> Option<u64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    let (number, multiplier): (&str, u64) =
        if let Some(n) = lower.strip_suffix("kb").or_else(|| lower.strip_suffix('k')) {
            (n, 1024)
        } else if let Some(n) = lower.strip_suffix("mb").or_else(|| lower.strip_suffix('m')) {
            (n, 1024 * 1024)
        } else if let Some(n) = lower.strip_suffix("gb").or_else(|| lower.strip_suffix('g')) {
            (n, 1024 * 1024 * 1024)
        } else if let Some(n) = lower.strip_suffix("tb").or_else(|| lower.strip_suffix('t')) {
            (n, 1024_u64.pow(4))
        } else {
            return lower.parse::<u64>().ok();
        };
    let value = number.trim().parse::<f64>().ok()?;
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    let bytes = value * multiplier as f64;
    if bytes > u64::MAX as f64 {
        return None;
    }
    Some(bytes as u64)
}

fn parse_size_value(val: &Value, field: &str) -> Result<u64, String> {
    if let Some(n) = val.as_u64() {
        return Ok(n);
    }
    if let Some(s) = val.as_str() {
        return parse_byte_size_str(s).ok_or_else(|| format!("invalid {field} size value: '{s}'"));
    }
    Err(format!(
        "{field} must be a non-negative integer or size string"
    ))
}

fn parse_time_spec(s: &str) -> Result<SystemTime, String> {
    if let Ok(dt) = humantime::parse_rfc3339(s) {
        return Ok(dt);
    }
    match humantime::parse_duration(s) {
        Ok(age) => SystemTime::now()
            .checked_sub(age)
            .ok_or_else(|| "duration too large".to_owned()),
        Err(e) => Err(format!("invalid date/time or duration '{s}': {e}")),
    }
}

fn parse_filter_args(args: &Value) -> Result<(FilterConfig, String), String> {
    let mut cfg = FilterConfig::default();
    let mut parts: Vec<String> = Vec::new();

    if let Some(arr) = args.get("include") {
        let items = arr
            .as_array()
            .ok_or_else(|| "include must be an array of glob strings".to_owned())?;
        let mut raw = Vec::with_capacity(items.len());
        for item in items {
            let s = item
                .as_str()
                .ok_or_else(|| "include entries must be strings".to_owned())?;
            let pat = crate::filter::compile_pattern(s)
                .map_err(|e| format!("invalid include glob '{s}': {e}"))?;
            cfg.includes.push(pat);
            raw.push(s.to_owned());
        }
        if !raw.is_empty() {
            raw.sort();
            parts.push(format!("include={}", raw.join(",")));
        }
    }

    if let Some(arr) = args.get("exclude") {
        let items = arr
            .as_array()
            .ok_or_else(|| "exclude must be an array of glob strings".to_owned())?;
        let mut raw = Vec::with_capacity(items.len());
        for item in items {
            let s = item
                .as_str()
                .ok_or_else(|| "exclude entries must be strings".to_owned())?;
            let pat = crate::filter::compile_pattern(s)
                .map_err(|e| format!("invalid exclude glob '{s}': {e}"))?;
            cfg.excludes.push(pat);
            raw.push(s.to_owned());
        }
        if !raw.is_empty() {
            raw.sort();
            parts.push(format!("exclude={}", raw.join(",")));
        }
    }

    if let Some(val) = args.get("min_size").filter(|v| !v.is_null()) {
        let sz = parse_size_value(val, "min_size")?;
        cfg.min_size = Some(sz);
        parts.push(format!("min_size={sz}"));
    }

    if let Some(val) = args.get("max_size").filter(|v| !v.is_null()) {
        let sz = parse_size_value(val, "max_size")?;
        cfg.max_size = Some(sz);
        parts.push(format!("max_size={sz}"));
    }

    if let Some(val) = args.get("older_than").filter(|v| !v.is_null()) {
        let s = val
            .as_str()
            .ok_or_else(|| "older_than must be a string".to_owned())?;
        cfg.older_than = Some(parse_time_spec(s)?);
        parts.push(format!("older_than={s}"));
    }

    if let Some(val) = args.get("newer_than").filter(|v| !v.is_null()) {
        let s = val
            .as_str()
            .ok_or_else(|| "newer_than must be a string".to_owned())?;
        cfg.newer_than = Some(parse_time_spec(s)?);
        parts.push(format!("newer_than={s}"));
    }

    Ok((cfg, parts.join(";")))
}

fn call_zap_preview(args: &Value) -> Value {
    let paths = match parse_paths_arg(args) {
        Ok(p) => p,
        Err(msg) => return tool_err(json!({ "error_code": "INVALID_INPUT", "error": msg })),
    };
    let recycle = args
        .get("recycle")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let only_empty = args
        .get("only_empty")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let contents_only = args
        .get("contents_only")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let prune_empty = args
        .get("prune_empty")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let (filter, filter_summary) = match parse_filter_args(args) {
        Ok(f) => f,
        Err(msg) => return tool_err(json!({ "error_code": "INVALID_INPUT", "error": msg })),
    };

    if recycle && (only_empty || contents_only || !filter.is_empty()) {
        return tool_err(json!({
            "error_code": "INVALID_INPUT",
            "error": "recycle mode cannot be combined with only_empty, contents_only, or filters"
        }));
    }
    if only_empty && (contents_only || !filter.is_empty()) {
        return tool_err(json!({
            "error_code": "INVALID_INPUT",
            "error": "only_empty mode cannot be combined with contents_only or filters"
        }));
    }

    let preview_mode = if recycle {
        PreviewMode::Recycle
    } else if only_empty {
        PreviewMode::OnlyEmpty
    } else {
        PreviewMode::Permanent
    };
    let mode_str = if recycle {
        "recycle"
    } else if only_empty {
        "only_empty"
    } else {
        "delete"
    };

    let report = match crate::delete::preview_paths(&paths, &filter, preview_mode, false) {
        Ok(r) => r,
        Err(err) => {
            return tool_err(json!({
                "error_code": Reason::stable_code_for_message(&err.to_string()),
                "error": err.to_string(),
            }))
        }
    };

    let plan_digest = crate::schema::compute_plan_digest(
        &paths,
        mode_str,
        contents_only,
        prune_empty,
        &filter_summary,
    );

    let refused_paths: Vec<Value> = report
        .refused_paths
        .iter()
        .map(|r| {
            json!({
                "path": r.path.to_string_lossy(),
                "reason": r.reason,
            })
        })
        .collect();
    let preview_errors: Vec<Value> = report
        .preview_errors
        .iter()
        .map(|e| {
            json!({
                "path": e.path.to_string_lossy(),
                "message": e.message,
            })
        })
        .collect();

    tool_ok(json!({
        "mode": mode_str,
        "plan_digest": plan_digest,
        "stats": {
            "files": report.stats.files,
            "dirs": report.stats.dirs,
            "links": report.stats.links,
            "entries": report.stats.entries,
            "bytes": report.stats.bytes,
        },
        "would_refuse": report.would_refuse,
        "refused_paths": refused_paths,
        "preview_errors": preview_errors,
    }))
}

fn call_zap_delete(args: &Value) -> Value {
    let paths = match parse_paths_arg(args) {
        Ok(p) => p,
        Err(msg) => return tool_err(json!({ "error_code": "INVALID_INPUT", "error": msg })),
    };
    let mode_str = args.get("mode").and_then(Value::as_str).unwrap_or("delete");
    if !matches!(mode_str, "delete" | "recycle" | "shred") {
        return tool_err(json!({
            "error_code": "INVALID_INPUT",
            "error": format!("mode must be delete, recycle, or shred; got '{mode_str}'")
        }));
    }
    let contents_only = args
        .get("contents_only")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let prune_empty = args
        .get("prune_empty")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let max_files = match args.get("max_files").filter(|v| !v.is_null()) {
        Some(v) => match v.as_u64() {
            Some(n) => Some(n),
            None => {
                return tool_err(json!({
                    "error_code": "INVALID_INPUT",
                    "error": "max_files must be a non-negative integer"
                }))
            }
        },
        None => None,
    };
    let max_bytes = match args.get("max_bytes").filter(|v| !v.is_null()) {
        Some(v) => match parse_size_value(v, "max_bytes") {
            Ok(n) => Some(n),
            Err(msg) => return tool_err(json!({ "error_code": "INVALID_INPUT", "error": msg })),
        },
        None => None,
    };
    let expect_plan = match args.get("expect_plan").filter(|v| !v.is_null()) {
        Some(v) => match v.as_str() {
            Some(s) => Some(s.to_owned()),
            None => {
                return tool_err(json!({
                    "error_code": "INVALID_INPUT",
                    "error": "expect_plan must be a string"
                }))
            }
        },
        None => None,
    };
    let (filter, filter_summary) = match parse_filter_args(args) {
        Ok(f) => f,
        Err(msg) => return tool_err(json!({ "error_code": "INVALID_INPUT", "error": msg })),
    };

    if mode_str == "recycle" && (contents_only || !filter.is_empty()) {
        return tool_err(json!({
            "error_code": "INVALID_INPUT",
            "error": "recycle mode cannot be combined with contents_only or filters"
        }));
    }

    let plan_digest = crate::schema::compute_plan_digest(
        &paths,
        mode_str,
        contents_only,
        prune_empty,
        &filter_summary,
    );
    if let Some(expected) = expect_plan {
        if !expected.eq_ignore_ascii_case(&plan_digest) {
            return tool_err(json!({
                "error_code": "PLAN_MISMATCH",
                "error": "plan_digest does not match expect_plan; nothing was deleted",
                "expected": expected,
                "actual": plan_digest,
            }));
        }
    }

    let preview_mode = if mode_str == "recycle" {
        PreviewMode::Recycle
    } else {
        PreviewMode::Permanent
    };
    let preview = match crate::delete::preview_paths(&paths, &filter, preview_mode, false) {
        Ok(r) => r,
        Err(err) => {
            return tool_err(json!({
                "error_code": Reason::stable_code_for_message(&err.to_string()),
                "error": err.to_string(),
            }))
        }
    };

    if preview.would_refuse {
        let refused: Vec<Value> = preview
            .refused_paths
            .iter()
            .map(|r| json!({ "path": r.path.to_string_lossy(), "reason": r.reason }))
            .collect();
        return tool_err(json!({
            "error_code": "PROTECTED_PATH",
            "error": "safety guard refused one or more target paths; nothing was deleted",
            "refused_paths": refused,
        }));
    }

    if let Some(limit) = max_files {
        if preview.stats.files > limit {
            return tool_err(json!({
                "error_code": "LIMIT_EXCEEDED",
                "error": format!(
                    "preview file count ({}) exceeds max_files ({limit}); nothing was deleted",
                    preview.stats.files
                ),
                "preview_files": preview.stats.files,
                "max_files": limit,
            }));
        }
    }
    if let Some(limit) = max_bytes {
        if preview.stats.bytes > limit {
            return tool_err(json!({
                "error_code": "LIMIT_EXCEEDED",
                "error": format!(
                    "preview byte total ({}) exceeds max_bytes ({limit}); nothing was deleted",
                    preview.stats.bytes
                ),
                "preview_bytes": preview.stats.bytes,
                "max_bytes": limit,
            }));
        }
    }

    let mut succeeded = 0u64;
    let mut skipped = 0u64;
    let mut failed = 0u64;
    let mut results = Vec::with_capacity(paths.len());
    let mut journal_outcomes: Vec<PathOutcome> = Vec::with_capacity(paths.len());

    for path in &paths {
        let mut opts = DeleteOptions::default()
            .silent()
            .with_filter(filter.clone());
        if mode_str == "recycle" {
            opts = opts.recycle();
        } else if mode_str == "shred" {
            opts = opts.shred();
        }
        if contents_only {
            opts = opts.contents_only();
        }
        if prune_empty {
            opts = opts.prune_empty();
        }
        // MCP never enables allow_dangerous.
        let abs_path = std::path::absolute(path).unwrap_or_else(|_| path.clone());
        match crate::delete::delete_path_outcome(path, opts) {
            Ok(DeleteOutcome::Completed) => {
                succeeded += 1;
                journal_outcomes.push((abs_path, None));
                results.push(json!({
                    "path": path.to_string_lossy(),
                    "status": "succeeded",
                }));
            }
            Ok(DeleteOutcome::Skipped) => {
                skipped += 1;
                journal_outcomes.push((abs_path, Some(crate::journal::SKIPPED.to_owned())));
                results.push(json!({
                    "path": path.to_string_lossy(),
                    "status": "skipped",
                }));
            }
            Err(err) => {
                failed += 1;
                let msg = err.to_string();
                let reason = Reason::classify(&msg);
                let locked_by = if reason == Reason::Locked {
                    crate::lock_inspector::find_locking_processes(path)
                } else {
                    Vec::new()
                };
                journal_outcomes.push((abs_path, Some(msg.clone())));
                results.push(json!({
                    "path": path.to_string_lossy(),
                    "status": "failed",
                    "error": msg,
                    "error_code": Reason::stable_code_for_message(&msg),
                    "retryable": reason.is_retryable(),
                    "hint": reason.english_hint(),
                    "locked_by": locked_by,
                }));
            }
        }
    }

    if !crate::journal::is_disabled_by_env() {
        let action = match mode_str {
            "recycle" => JournalAction::Recycle,
            "shred" => JournalAction::Shred,
            _ => JournalAction::Delete,
        };
        let _ = crate::journal::record(action, &journal_outcomes);
    }

    let payload = json!({
        "mode": mode_str,
        "plan_digest": plan_digest,
        "succeeded": succeeded,
        "skipped": skipped,
        "failed": failed,
        "results": results,
    });
    if failed > 0 {
        tool_err(payload)
    } else {
        tool_ok(payload)
    }
}

fn call_zap_sweep_scan(args: &Value) -> Value {
    let Some(root_str) = args
        .get("root")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return tool_err(json!({
            "error_code": "INVALID_INPUT",
            "error": "root must be a non-empty directory path string"
        }));
    };
    let min_age_days = match args.get("min_age_days").filter(|v| !v.is_null()) {
        Some(v) => match v.as_u64() {
            Some(n) => Some(n),
            None => {
                return tool_err(json!({
                    "error_code": "INVALID_INPUT",
                    "error": "min_age_days must be a non-negative integer"
                }))
            }
        },
        None => None,
    };
    let max_depth = match args.get("max_depth").filter(|v| !v.is_null()) {
        Some(v) => match v
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .filter(|&n| n > 0)
        {
            Some(n) => Some(n),
            None => {
                return tool_err(json!({
                    "error_code": "INVALID_INPUT",
                    "error": "max_depth must be a positive integer"
                }))
            }
        },
        None => None,
    };
    let kinds = match args.get("kinds").filter(|v| !v.is_null()) {
        Some(v) => match v.as_array() {
            Some(arr) => {
                let mut out = Vec::with_capacity(arr.len());
                for item in arr {
                    match item.as_str() {
                        Some(s) => out.push(s.to_owned()),
                        None => {
                            return tool_err(json!({
                                "error_code": "INVALID_INPUT",
                                "error": "kinds entries must be strings"
                            }))
                        }
                    }
                }
                out
            }
            None => {
                return tool_err(json!({
                    "error_code": "INVALID_INPUT",
                    "error": "kinds must be an array of strings"
                }))
            }
        },
        None => Vec::new(),
    };
    let sort_by = match args.get("sort").and_then(Value::as_str).unwrap_or("size") {
        "size" => SweepSort::SizeDesc,
        "age" => SweepSort::AgeDesc,
        "path" => SweepSort::PathAsc,
        other => {
            return tool_err(json!({
                "error_code": "INVALID_INPUT",
                "error": format!("sort must be size, age, or path; got '{other}'")
            }))
        }
    };

    let options = SweepOptions {
        min_age_days,
        kinds,
        max_depth,
        sort_by,
    };

    match crate::sweep::scan_sweep(Path::new(root_str), &options) {
        Ok(report) => match serde_json::to_value(&report) {
            Ok(val) => tool_ok(val),
            Err(err) => tool_err(json!({ "error_code": "IO_ERROR", "error": err.to_string() })),
        },
        Err(err) => tool_err(json!({
            "error_code": Reason::stable_code_for_message(&err.to_string()),
            "error": err.to_string(),
        })),
    }
}

fn parse_journal_line(line: &str) -> Option<Value> {
    let mut fields = line.splitn(4, '\t');
    let time = fields.next()?;
    let action = fields.next()?;
    let outcome = fields.next()?;
    let path = fields.next()?;
    let (status, error) = match outcome.strip_prefix("error: ") {
        Some(msg) => ("failed", Some(msg)),
        None if outcome == "ok" => ("succeeded", None),
        None => (outcome, None),
    };
    let kind = if path.starts_with("<batch") {
        "batch"
    } else {
        "path"
    };
    Some(json!({
        "kind": kind,
        "time": time,
        "action": action,
        "status": status,
        "error": error,
        "path": path,
    }))
}

fn call_zap_journal(args: &Value) -> Value {
    let limit = match args.get("limit").filter(|v| !v.is_null()) {
        Some(v) => match v.as_u64().and_then(|n| usize::try_from(n).ok()) {
            Some(n) if n > 0 => n.min(MAX_JOURNAL_LIMIT),
            _ => {
                return tool_err(json!({
                    "error_code": "INVALID_INPUT",
                    "error": "limit must be a positive integer"
                }))
            }
        },
        None => DEFAULT_JOURNAL_LIMIT,
    };

    let path = crate::journal::journal_path();
    match crate::journal::read_recent(limit) {
        Ok(lines) => {
            let entries: Vec<Value> = lines
                .iter()
                .filter_map(|line| parse_journal_line(line))
                .collect();
            tool_ok(json!({
                "journal": path.to_string_lossy(),
                "count": entries.len(),
                "entries": entries,
            }))
        }
        Err(err) => tool_err(json!({
            "error_code": Reason::stable_code_for_message(&err.to_string()),
            "error": err.to_string(),
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static MCP_TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let id = MCP_TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("zap-mcp-{label}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn parse_tool_payload(resp: &Value) -> Value {
        let text = resp["result"]["content"][0]["text"]
            .as_str()
            .expect("tool response text");
        serde_json::from_str(text).expect("valid JSON tool payload")
    }

    #[test]
    fn initialize_and_notification_handshakes() {
        let init_req = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {}
        });
        let resp = handle_mcp_request(&init_req).expect("initialize response");
        assert_eq!(resp["id"], 1);
        assert_eq!(resp["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(resp["result"]["serverInfo"]["name"], "zap");
        assert!(resp["result"]["capabilities"]["tools"].is_object());

        let notif = json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        });
        assert!(handle_mcp_request(&notif).is_none());
    }

    #[test]
    fn tools_list_exposes_four_typed_tools() {
        let req = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list"
        });
        let resp = handle_mcp_request(&req).expect("tools/list response");
        let tools = resp["result"]["tools"].as_array().expect("tools array");
        assert_eq!(tools.len(), 4);
        let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
        assert_eq!(
            names,
            vec!["zap_preview", "zap_delete", "zap_sweep_scan", "zap_journal"]
        );
        for tool in tools {
            assert!(tool["inputSchema"]["type"] == "object");
        }
    }

    #[test]
    fn zap_preview_and_delete_enforce_plan_and_limits() {
        let root = temp_dir("preview-delete");
        let file_a = root.join("a.txt");
        let file_b = root.join("b.txt");
        fs::write(&file_a, b"hello").unwrap();
        fs::write(&file_b, b"world!").unwrap();

        let preview_req = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "zap_preview",
                "arguments": {
                    "paths": [root.to_string_lossy()]
                }
            }
        });
        let preview_resp = handle_mcp_request(&preview_req).expect("preview response");
        assert_eq!(preview_resp["result"]["isError"], false);
        let payload = parse_tool_payload(&preview_resp);
        assert_eq!(payload["would_refuse"], false);
        assert_eq!(payload["stats"]["files"], 2);
        assert_eq!(payload["stats"]["bytes"], 11);
        let digest = payload["plan_digest"].as_str().expect("plan_digest");
        assert_eq!(digest.len(), 16);

        // Wrong expect_plan must refuse without deleting anything.
        let bad_plan_req = json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "zap_delete",
                "arguments": {
                    "paths": [root.to_string_lossy()],
                    "expect_plan": "0000000000000000"
                }
            }
        });
        let bad_plan_resp = handle_mcp_request(&bad_plan_req).expect("bad plan response");
        assert_eq!(bad_plan_resp["result"]["isError"], true);
        assert_eq!(
            parse_tool_payload(&bad_plan_resp)["error_code"],
            "PLAN_MISMATCH"
        );
        assert!(root.exists());

        // Exceeding max_files must refuse without deleting anything.
        let limit_req = json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "zap_delete",
                "arguments": {
                    "paths": [root.to_string_lossy()],
                    "expect_plan": digest,
                    "max_files": 1
                }
            }
        });
        let limit_resp = handle_mcp_request(&limit_req).expect("limit response");
        assert_eq!(limit_resp["result"]["isError"], true);
        assert_eq!(
            parse_tool_payload(&limit_resp)["error_code"],
            "LIMIT_EXCEEDED"
        );
        assert!(root.exists());

        // Matching plan and sufficient limits deletes the temp dir.
        let ok_req = json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {
                "name": "zap_delete",
                "arguments": {
                    "paths": [root.to_string_lossy()],
                    "expect_plan": digest,
                    "max_files": 5,
                    "max_bytes": "1KB"
                }
            }
        });
        let ok_resp = handle_mcp_request(&ok_req).expect("delete response");
        assert_eq!(ok_resp["result"]["isError"], false);
        let ok_payload = parse_tool_payload(&ok_resp);
        assert_eq!(ok_payload["succeeded"], 1);
        assert_eq!(ok_payload["failed"], 0);
        assert!(!root.exists());
    }

    #[test]
    fn zap_sweep_scan_discovers_artifacts_in_temp_dir() {
        let root = temp_dir("sweep");
        let project = root.join("demo-crate");
        let target = project.join("target");
        fs::create_dir_all(target.join("debug")).unwrap();
        fs::write(project.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();
        fs::write(target.join("debug").join("demo.bin"), vec![1u8; 256]).unwrap();

        let req = json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "zap_sweep_scan",
                "arguments": {
                    "root": root.to_string_lossy(),
                    "sort": "size"
                }
            }
        });
        let resp = handle_mcp_request(&req).expect("sweep response");
        assert_eq!(resp["result"]["isError"], false);
        let payload = parse_tool_payload(&resp);
        let candidates = payload["candidates"].as_array().expect("candidates");
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0]["kind"], "rust-target");
        assert_eq!(candidates[0]["size_bytes"], 256);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn zap_journal_returns_structured_entries() {
        let req = json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "tools/call",
            "params": {
                "name": "zap_journal",
                "arguments": {
                    "limit": 5
                }
            }
        });
        let resp = handle_mcp_request(&req).expect("journal response");
        assert_eq!(resp["result"]["isError"], false);
        let payload = parse_tool_payload(&resp);
        assert!(payload["journal"].is_string());
        assert!(payload["entries"].is_array());
    }

    #[test]
    fn zap_delete_refuses_protected_path() {
        #[cfg(windows)]
        let protected = r"C:\Windows";
        #[cfg(not(windows))]
        let protected = "/etc";

        let req = json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": {
                "name": "zap_delete",
                "arguments": {
                    "paths": [protected]
                }
            }
        });
        let resp = handle_mcp_request(&req).expect("delete response");
        assert_eq!(resp["result"]["isError"], true);
        assert_eq!(parse_tool_payload(&resp)["error_code"], "PROTECTED_PATH");
    }
}
