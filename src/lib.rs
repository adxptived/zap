pub mod batch;
pub mod cli;
pub mod completions;
pub mod context_menu;
pub mod delete;
pub mod failure_report;
pub mod filter;
pub mod git_ignored;
pub mod instant_vacate;
pub mod journal;
pub mod lock_inspector;
pub mod mcp;
pub mod messages;
pub mod parallelism;
pub mod path_utils;
pub mod process_priority;
pub mod protect;
pub mod quarantine;
pub mod reboot_delete;
pub mod recipes;
#[cfg(windows)]
pub mod recycle;
pub mod risk;
pub mod scan;
pub mod schema;
pub mod settings;
#[cfg(windows)]
pub mod shell_verb;
pub mod shred;
pub mod size;
pub mod status;
pub mod stop;
pub mod sweep;
pub mod trace;
#[cfg(windows)]
mod tree_delete;
#[cfg(windows)]
pub mod winapi;
