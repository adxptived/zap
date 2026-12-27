# Zap Integrations Guide

Zap works from the command line, Windows Explorer, alternative file managers, and search launchers. Because all three binaries (`zap.exe`, `zapg.exe`, `zapw.exe`) support `--paths-file` (UTF-16LE and UTF-8 manifest files), you can pass arbitrarily large multi-selections without hitting the Windows command-line length limit.

> **Binary roles**
> - `zapg.exe` — opens the Zap confirmation GUI before deleting (recommended default for toolbar buttons and hotkeys).
> - `zapw.exe` — windowless worker for immediate deletion (`--yes`) or Recycle Bin (`--yes --recycle`) with HUD progress.
> - `zap.exe` — interactive / scriptable CLI.

---

## Total Commander

Total Commander's `%WL` placeholder writes all selected paths to a temporary UTF-16LE file, which Zap reads losslessly via `--paths-file`.

### Toolbar Button (Delete with Confirmation)

1. Right-click an empty spot on the Total Commander button bar and choose **Change...**.
2. Click **Add** and fill in:
   - **Command:** `zapg.exe` (or full path `%LOCALAPPDATA%\Programs\Zap\bin\zapg.exe`)
   - **Parameters:** `--paths-file %WL`
   - **Icon file:** `%LOCALAPPDATA%\Programs\Zap\bin\zap.ico`
   - **Tooltip:** `Zap: Delete with confirmation`

### Toolbar Button (Quick Permanent Delete — No Confirmation)

- **Command:** `zapw.exe`
- **Parameters:** `--yes --paths-file %WL`
- **Tooltip:** `Zap: Delete permanently (no confirmation)`

### Toolbar Button (Move to Recycle Bin)

- **Command:** `zapw.exe`
- **Parameters:** `--yes --recycle --paths-file %WL`
- **Tooltip:** `Zap: Move to Recycle Bin`

---

## Double Commander

Double Commander writes a UTF-8 or UTF-16LE list of selected items using `%LU` (UTF-8) or `%LW` (UTF-16LE).

1. Right-click the toolbar → **Insert New Button** → **Internal/External command**.
2. Configure:
   - **Command:** `%LOCALAPPDATA%\Programs\Zap\bin\zapg.exe`
   - **Parameters:** `--paths-file %LW`
   - **Icon:** `%LOCALAPPDATA%\Programs\Zap\bin\zap.ico`
   - **Tooltip:** `Zap: Delete with confirmation`

For immediate windowless deletion, use `zapw.exe` with `--yes --paths-file %LW` (or `--yes --recycle --paths-file %LW` for Recycle Bin).

---

## Directory Opus

Directory Opus generates a UTF-16LE file list using `{allfilepath|filem}` (or `{allfilepath|filem|utf8}` for UTF-8).

1. Open **Settings → Customize Toolbars...**
2. Create a new button and set **Function** to **Standard Function (Opus or external)**:

```text
"%LOCALAPPDATA%\Programs\Zap\bin\zapg.exe" --paths-file {allfilepath|filem}
```

For quick permanent deletion without confirmation:

```text
"%LOCALAPPDATA%\Programs\Zap\bin\zapw.exe" --yes --paths-file {allfilepath|filem}
```

For Recycle Bin:

```text
"%LOCALAPPDATA%\Programs\Zap\bin\zapw.exe" --yes --recycle --paths-file {allfilepath|filem}
```

---

## Everything Search (voidtools)

You can invoke Zap directly on search results in Everything:

### Option A — Context Menu (Automatic)
If Zap's Explorer shell extension is registered (`zapg.exe --register-menu`), right-clicking any selection in Everything shows the **Zap** context menu automatically.

### Option B — Custom Open / Keyboard Shortcut (Everything 1.5+)
In **Tools → Options → Context Menu** or **Keyboard**, bind a custom command:

```text
$exec("%LOCALAPPDATA%\Programs\Zap\bin\zapg.exe" "%1")
```

For multi-selection batches, use Everything's file-list export or right-click → **Zap** via the shell extension.

---

## PowerShell Profile & Tab Completions

Add Zap tab completions to your PowerShell profile (`$PROFILE`):

```powershell
# Generate and load Zap completions in PowerShell
if (Get-Command zap -ErrorAction SilentlyContinue) {
    zap --completions powershell | Out-String | Invoke-Expression
}
```

Optional convenient aliases in `$PROFILE`:

```powershell
# Preview before deleting (safe default)
function zap-dry { zap --dry-run @args }

# Send to Recycle Bin via Zap
function zap-bin { zap --yes --recycle @args }
```

Other supported shells:

```bash
# Bash
eval "$(zap --completions bash)"

# Zsh
eval "$(zap --completions zsh)"

# Fish
zap --completions fish | source
```

---

## Windows Terminal

### Add a "Zap CLI" Profile or Action

In Windows Terminal `settings.json` (`Ctrl+,` → **Open JSON file**), you can add a quick action to open a shell in the current directory or run `zap --dry-run`:

```json
{
    "actions": [
        {
            "command": {
                "action": "sendInput",
                "input": "zap --dry-run "
            },
            "id": "User.ZapDryRun",
            "keys": "ctrl+shift+delete"
        }
    ]
}
```

### Tip: Fast Cleanup of Build Artifacts
Zap includes built-in presets and filters for developer directories:

```powershell
# Preview cleanup of node_modules / target / build directories
zap --dry-run .\target .\node_modules

# Delete only empty directories
zap --yes --only-empty .\scratch

# Delete files older than 30 days
zap --yes --older-than 30d .\logs
```
