//! Shell completion script generator for `zap` (`--completions <shell>`).

/// Supported shells for completion script generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    PowerShell,
    Bash,
    Zsh,
    Fish,
}

impl ShellKind {
    /// Parse a shell name (case-insensitive).
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "powershell" | "pwsh" | "ps" => Some(Self::PowerShell),
            "bash" => Some(Self::Bash),
            "zsh" => Some(Self::Zsh),
            "fish" => Some(Self::Fish),
            _ => None,
        }
    }

    /// Canonical lowercase name for this shell.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PowerShell => "powershell",
            Self::Bash => "bash",
            Self::Zsh => "zsh",
            Self::Fish => "fish",
        }
    }
}

/// Generate a standalone shell completion script for `zap`.
pub fn generate_completions(shell: ShellKind) -> String {
    match shell {
        ShellKind::PowerShell => generate_powershell(),
        ShellKind::Bash => generate_bash(),
        ShellKind::Zsh => generate_zsh(),
        ShellKind::Fish => generate_fish(),
    }
}

fn generate_powershell() -> String {
    r#"# PowerShell completion for zap
# Add to $PROFILE: zap --completions powershell | Out-String | Invoke-Expression

Register-ArgumentCompleter -Native -CommandName @('zap', 'zap.exe') -ScriptBlock {
    param($wordToComplete, $commandAst, $cursorPosition)

    $elements = $commandAst.CommandElements
    $prev = if ($elements.Count -ge 2) {
        $elements[$elements.Count - 2].Extent.Text
    } else {
        ''
    }

    if ($prev -eq '--impact') {
        return @('low', 'balanced', 'fast') |
            Where-Object { $_ -like "$wordToComplete*" } |
            ForEach-Object { [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_) }
    }
    if ($prev -eq '--completions') {
        return @('powershell', 'bash', 'zsh', 'fish') |
            Where-Object { $_ -like "$wordToComplete*" } |
            ForEach-Object { [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_) }
    }
    if ($prev -eq '--color') {
        return @('auto', 'always', 'never') |
            Where-Object { $_ -like "$wordToComplete*" } |
            ForEach-Object { [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_) }
    }

    $flags = @(
        [PSCustomObject]@{ Name = 'sweep'; Tip = 'Scan for developer build artifacts' }
        [PSCustomObject]@{ Name = '--dry-run'; Tip = 'Preview without deleting' }
        [PSCustomObject]@{ Name = '-n'; Tip = 'Alias for --dry-run' }
        [PSCustomObject]@{ Name = '--yes'; Tip = 'Delete without interactive confirmation' }
        [PSCustomObject]@{ Name = '-y'; Tip = 'Alias for --yes' }
        [PSCustomObject]@{ Name = '--force'; Tip = 'Alias for --yes' }
        [PSCustomObject]@{ Name = '--recycle'; Tip = 'Move items to Recycle Bin (Windows)' }
        [PSCustomObject]@{ Name = '--shred'; Tip = 'Overwrite files with random data before deleting' }
        [PSCustomObject]@{ Name = '--shred-passes'; Tip = 'Number of shred overwrite passes (1-35)' }
        [PSCustomObject]@{ Name = '--only-empty'; Tip = 'Only delete empty directories' }
        [PSCustomObject]@{ Name = '--contents-only'; Tip = 'Delete directory contents, keep root folder' }
        [PSCustomObject]@{ Name = '--prune-empty'; Tip = 'Remove empty directories left after filtering' }
        [PSCustomObject]@{ Name = '--instant-vacate'; Tip = 'Rename aside before background deletion' }
        [PSCustomObject]@{ Name = '--quarantine'; Tip = 'Move targets to quarantine staging area' }
        [PSCustomObject]@{ Name = '--git-ignored'; Tip = 'Target git-ignored files only' }
        [PSCustomObject]@{ Name = '--keep-secrets'; Tip = 'Exclude secret/credential files' }
        [PSCustomObject]@{ Name = '--recipe'; Tip = 'Apply a named cleanup recipe' }
        [PSCustomObject]@{ Name = '--schedule-reboot'; Tip = 'Schedule locked files for deletion on reboot' }
        [PSCustomObject]@{ Name = '--include'; Tip = 'Only delete entries matching glob pattern' }
        [PSCustomObject]@{ Name = '--exclude'; Tip = 'Skip entries matching glob pattern' }
        [PSCustomObject]@{ Name = '--min-size'; Tip = 'Only delete files at least this size' }
        [PSCustomObject]@{ Name = '--max-size'; Tip = 'Only delete files at most this size' }
        [PSCustomObject]@{ Name = '--older-than'; Tip = 'Only delete entries older than age or RFC 3339 time' }
        [PSCustomObject]@{ Name = '--newer-than'; Tip = 'Only delete entries newer than age or RFC 3339 time' }
        [PSCustomObject]@{ Name = '--max-files'; Tip = 'Abort if preview file count exceeds limit' }
        [PSCustomObject]@{ Name = '--max-bytes'; Tip = 'Abort if preview byte total exceeds limit' }
        [PSCustomObject]@{ Name = '--expect-plan'; Tip = 'Require preview plan digest to match before deleting' }
        [PSCustomObject]@{ Name = '--max-errors'; Tip = 'Stop after this many deletion errors' }
        [PSCustomObject]@{ Name = '--summary-only'; Tip = 'Print only the final summary' }
        [PSCustomObject]@{ Name = '--json'; Tip = 'Emit a single JSON document on stdout' }
        [PSCustomObject]@{ Name = '--json-stream'; Tip = 'Emit newline-delimited JSON progress events' }
        [PSCustomObject]@{ Name = '--paths-json'; Tip = 'Read target paths from a JSON array' }
        [PSCustomObject]@{ Name = '--schema'; Tip = 'Print CLI JSON schema manifest and exit' }
        [PSCustomObject]@{ Name = '--print-skill'; Tip = 'Print AI-agent skill guide (SKILL.md) and exit' }
        [PSCustomObject]@{ Name = '--mcp'; Tip = 'Run MCP JSON-RPC 2.0 server over stdio' }
        [PSCustomObject]@{ Name = '--completions'; Tip = 'Generate shell completions (powershell|bash|zsh|fish)' }
        [PSCustomObject]@{ Name = '--interactive'; Tip = 'Launch interactive selection prompt' }
        [PSCustomObject]@{ Name = '--threads'; Tip = 'Number of worker threads' }
        [PSCustomObject]@{ Name = '-j'; Tip = 'Alias for --threads' }
        [PSCustomObject]@{ Name = '--impact'; Tip = 'System impact profile (low|balanced|fast)' }
        [PSCustomObject]@{ Name = '--journal'; Tip = 'Show recent operation journal entries' }
        [PSCustomObject]@{ Name = '--no-journal'; Tip = 'Disable operation journaling for this run' }
        [PSCustomObject]@{ Name = '--quiet'; Tip = 'Suppress human output except errors' }
        [PSCustomObject]@{ Name = '-q'; Tip = 'Alias for --quiet' }
        [PSCustomObject]@{ Name = '--silent'; Tip = 'Suppress progress and summaries' }
        [PSCustomObject]@{ Name = '--color'; Tip = 'Color mode (auto|always|never)' }
        [PSCustomObject]@{ Name = '--no-color'; Tip = 'Disable ANSI colors' }
        [PSCustomObject]@{ Name = '--stdin0'; Tip = 'Read NUL-terminated paths from stdin' }
        [PSCustomObject]@{ Name = '--batch'; Tip = 'Merge concurrent Explorer launches' }
        [PSCustomObject]@{ Name = '--paths-file'; Tip = 'Read target paths from manifest file' }
        [PSCustomObject]@{ Name = '--consume-paths-file'; Tip = 'Read and remove one-shot manifest file' }
        [PSCustomObject]@{ Name = '--no-size-preview'; Tip = 'Skip size calculation in confirmation preview' }
        [PSCustomObject]@{ Name = '--help'; Tip = 'Show help information' }
        [PSCustomObject]@{ Name = '-h'; Tip = 'Alias for --help' }
        [PSCustomObject]@{ Name = '--version'; Tip = 'Show version information' }
        [PSCustomObject]@{ Name = '-V'; Tip = 'Alias for --version' }
    )

    if ($wordToComplete -like '-*' -or $elements.Count -le 2) {
        $flags |
            Where-Object { $_.Name -like "$wordToComplete*" } |
            ForEach-Object {
                [System.Management.Automation.CompletionResult]::new($_.Name, $_.Name, 'ParameterName', $_.Tip)
            }
    }
}
"#
    .to_owned()
}

fn generate_bash() -> String {
    r#"# Bash completion for zap
# Source via: eval "$(zap --completions bash)"

_zap_completions() {
    local cur prev
    cur="${COMP_WORDS[COMP_CWORD]}"
    prev="${COMP_WORDS[COMP_CWORD-1]}"

    case "$prev" in
        --impact)
            COMPREPLY=( $(compgen -W "low balanced fast" -- "$cur") )
            return 0
            ;;
        --completions)
            COMPREPLY=( $(compgen -W "powershell bash zsh fish" -- "$cur") )
            return 0
            ;;
        --color)
            COMPREPLY=( $(compgen -W "auto always never" -- "$cur") )
            return 0
            ;;
        --paths-file|--consume-paths-file)
            COMPREPLY=( $(compgen -f -- "$cur") )
            return 0
            ;;
    esac

    local flags="sweep --dry-run -n --yes -y --force --recycle --shred --shred-passes --only-empty --contents-only --prune-empty --instant-vacate --quarantine --git-ignored --keep-secrets --recipe --schedule-reboot --include --exclude --min-size --max-size --older-than --newer-than --max-files --max-bytes --expect-plan --max-errors --summary-only --json --json-stream --paths-json --schema --print-skill --mcp --completions --interactive --threads -j --impact --journal --no-journal --quiet -q --silent --color --no-color --stdin0 --batch --paths-file --consume-paths-file --no-size-preview --help -h --version -V"

    if [[ "$cur" == -* || "$COMP_CWORD" -eq 1 ]]; then
        COMPREPLY=( $(compgen -W "$flags" -- "$cur") )
        return 0
    fi

    COMPREPLY=( $(compgen -f -- "$cur") )
}

complete -F _zap_completions zap
"#
    .to_owned()
}

fn generate_zsh() -> String {
    r#"#compdef zap
# Zsh completion for zap
# Install to a directory in $fpath as _zap, or: eval "$(zap --completions zsh)"

_zap() {
    _arguments -s -S \
        '1:subcommand or path:((sweep\:"Scan for developer build artifacts"))' \
        '(--dry-run -n)'{--dry-run,-n}'[Preview what would be deleted without removing]' \
        '(--yes -y --force)'{--yes,-y,--force}'[Delete without interactive confirmation]' \
        '--recycle[Move items to Recycle Bin (Windows)]' \
        '--shred[Overwrite files with random data before deleting]' \
        '--shred-passes[Number of shred overwrite passes (1-35)]:passes:' \
        '--only-empty[Only delete empty directories]' \
        '--contents-only[Delete directory contents while keeping the root directory]' \
        '--prune-empty[Remove empty directories left after filtering]' \
        '--instant-vacate[Rename aside before deleting]' \
        '--quarantine[Move targets to quarantine staging area]' \
        '--git-ignored[Target git-ignored files only]' \
        '--keep-secrets[Exclude secret and credential files]' \
        '--recipe[Apply a named cleanup recipe]:recipe:' \
        '--schedule-reboot[Schedule locked files for deletion on reboot]' \
        '*--include[Only delete entries matching glob]:glob:' \
        '*--exclude[Skip entries matching glob]:glob:' \
        '--min-size[Only delete files at least this size]:size:' \
        '--max-size[Only delete files at most this size]:size:' \
        '--older-than[Only delete entries older than age or RFC 3339 timestamp]:time:' \
        '--newer-than[Only delete entries newer than age or RFC 3339 timestamp]:time:' \
        '--max-files[Abort if preview file count exceeds limit]:count:' \
        '--max-bytes[Abort if preview byte total exceeds limit]:size:' \
        '--expect-plan[Require preview plan digest to match before deleting]:digest:' \
        '--max-errors[Stop after this many deletion errors]:count:' \
        '--summary-only[Print only the final summary]' \
        '--json[Emit a single JSON document on stdout]' \
        '--json-stream[Emit newline-delimited JSON progress events]' \
        '--paths-json[Read target paths from a JSON array]:json:' \
        '--schema[Print CLI JSON schema manifest and exit]' \
        '--print-skill[Print AI-agent skill guide (SKILL.md) and exit]' \
        '--mcp[Run MCP JSON-RPC 2.0 server over stdio]' \
        '--completions[Generate shell completion script]:shell:(powershell bash zsh fish)' \
        '--interactive[Launch interactive selection prompt]' \
        '(--threads -j)'{--threads,-j}'[Number of worker threads]:threads:' \
        '--impact[System impact profile]:impact:(low balanced fast)' \
        '--journal[Show recent operation journal entries]::count:' \
        '--no-journal[Disable operation journaling for this run]' \
        '(--quiet -q)'{--quiet,-q}'[Suppress human output except errors]' \
        '--silent[Suppress progress and summaries]' \
        '--color[Color output mode]:mode:(auto always never)' \
        '--no-color[Disable ANSI colors]' \
        '--stdin0[Read NUL-terminated paths from stdin]' \
        '--batch[Merge concurrent Explorer launches]' \
        '--paths-file[Read target paths from manifest file]:file:_files' \
        '--consume-paths-file[Read and remove one-shot manifest file]:file:_files' \
        '--no-size-preview[Skip size calculation in confirmation preview]' \
        '(--help -h)'{--help,-h}'[Show help information]' \
        '(--version -V)'{--version,-V}'[Show version information]' \
        '*:path:_files'
}

compdef _zap zap
"#
    .to_owned()
}

fn generate_fish() -> String {
    r#"# Fish completion for zap
# Save to ~/.config/fish/completions/zap.fish

complete -c zap -n "__fish_use_subcommand" -a "sweep" -d "Scan for developer build artifacts"
complete -c zap -s n -l dry-run -d "Preview what would be deleted without removing"
complete -c zap -s y -l yes -d "Delete without interactive confirmation"
complete -c zap -l force -d "Delete without interactive confirmation"
complete -c zap -l recycle -d "Move items to Recycle Bin (Windows)"
complete -c zap -l shred -d "Overwrite files with random data before deleting"
complete -c zap -l shred-passes -x -d "Number of shred overwrite passes (1-35)"
complete -c zap -l only-empty -d "Only delete empty directories"
complete -c zap -l contents-only -d "Delete directory contents while keeping the root directory"
complete -c zap -l prune-empty -d "Remove empty directories left after filtering"
complete -c zap -l instant-vacate -d "Rename aside before deleting"
complete -c zap -l quarantine -d "Move targets to quarantine staging area"
complete -c zap -l git-ignored -d "Target git-ignored files only"
complete -c zap -l keep-secrets -d "Exclude secret and credential files"
complete -c zap -l recipe -x -d "Apply a named cleanup recipe"
complete -c zap -l schedule-reboot -d "Schedule locked files for deletion on reboot"
complete -c zap -l include -x -d "Only delete entries matching glob pattern"
complete -c zap -l exclude -x -d "Skip entries matching glob pattern"
complete -c zap -l min-size -x -d "Only delete files at least this size"
complete -c zap -l max-size -x -d "Only delete files at most this size"
complete -c zap -l older-than -x -d "Only delete entries older than age or RFC 3339 time"
complete -c zap -l newer-than -x -d "Only delete entries newer than age or RFC 3339 time"
complete -c zap -l max-files -x -d "Abort if preview file count exceeds limit"
complete -c zap -l max-bytes -x -d "Abort if preview byte total exceeds limit"
complete -c zap -l expect-plan -x -d "Require preview plan digest to match before deleting"
complete -c zap -l max-errors -x -d "Stop after this many deletion errors"
complete -c zap -l summary-only -d "Print only the final summary"
complete -c zap -l json -d "Emit a single JSON document on stdout"
complete -c zap -l json-stream -d "Emit newline-delimited JSON progress events"
complete -c zap -l paths-json -x -d "Read target paths from a JSON array"
complete -c zap -l schema -d "Print CLI JSON schema manifest and exit"
complete -c zap -l print-skill -d "Print AI-agent skill guide (SKILL.md) and exit"
complete -c zap -l mcp -d "Run MCP JSON-RPC 2.0 server over stdio"
complete -c zap -l completions -x -a "powershell bash zsh fish" -d "Generate shell completion script"
complete -c zap -l interactive -d "Launch interactive selection prompt"
complete -c zap -s j -l threads -x -d "Number of worker threads"
complete -c zap -l impact -x -a "low balanced fast" -d "System impact profile"
complete -c zap -l journal -d "Show recent operation journal entries"
complete -c zap -l no-journal -d "Disable operation journaling for this run"
complete -c zap -s q -l quiet -d "Suppress human output except errors"
complete -c zap -l silent -d "Suppress progress and summaries"
complete -c zap -l color -x -a "auto always never" -d "Color output mode"
complete -c zap -l no-color -d "Disable ANSI colors"
complete -c zap -l stdin0 -d "Read NUL-terminated paths from stdin"
complete -c zap -l batch -d "Merge concurrent Explorer launches"
complete -c zap -l paths-file -r -d "Read target paths from manifest file"
complete -c zap -l consume-paths-file -r -d "Read and remove one-shot manifest file"
complete -c zap -l no-size-preview -d "Skip size calculation in confirmation preview"
complete -c zap -s h -l help -d "Show help information"
complete -c zap -s V -l version -d "Show version information"
"#
    .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const REQUIRED_TOKENS: &[&str] = &[
        "sweep",
        "dry-run",
        "yes",
        "recycle",
        "shred",
        "shred-passes",
        "only-empty",
        "contents-only",
        "prune-empty",
        "instant-vacate",
        "quarantine",
        "git-ignored",
        "keep-secrets",
        "recipe",
        "schedule-reboot",
        "include",
        "exclude",
        "min-size",
        "max-size",
        "older-than",
        "newer-than",
        "max-files",
        "max-bytes",
        "expect-plan",
        "max-errors",
        "summary-only",
        "json",
        "json-stream",
        "paths-json",
        "schema",
        "print-skill",
        "mcp",
        "completions",
        "interactive",
        "threads",
        "impact",
        "journal",
        "no-journal",
    ];

    #[test]
    fn parse_shell_kind_handles_aliases_and_case() {
        assert_eq!(ShellKind::parse("powershell"), Some(ShellKind::PowerShell));
        assert_eq!(ShellKind::parse("PWSH"), Some(ShellKind::PowerShell));
        assert_eq!(ShellKind::parse(" ps "), Some(ShellKind::PowerShell));
        assert_eq!(ShellKind::parse("bash"), Some(ShellKind::Bash));
        assert_eq!(ShellKind::parse("ZSH"), Some(ShellKind::Zsh));
        assert_eq!(ShellKind::parse("fish"), Some(ShellKind::Fish));
        assert_eq!(ShellKind::parse("cmd"), None);
        assert_eq!(ShellKind::parse(""), None);
    }

    #[test]
    fn all_shells_generate_valid_scripts_with_all_flags() {
        let cases = [
            (ShellKind::PowerShell, "Register-ArgumentCompleter"),
            (ShellKind::Bash, "complete -F _zap_completions zap"),
            (ShellKind::Zsh, "#compdef zap"),
            (ShellKind::Fish, "complete -c zap"),
        ];
        for (shell, marker) in cases {
            let script = generate_completions(shell);
            assert!(
                !script.trim().is_empty(),
                "script for {:?} must not be empty",
                shell
            );
            assert!(
                script.contains(marker),
                "script for {:?} missing expected shell marker `{marker}`",
                shell
            );
            for token in REQUIRED_TOKENS {
                assert!(
                    script.contains(token),
                    "script for {:?} missing token `{token}`",
                    shell
                );
            }
        }
    }
}
