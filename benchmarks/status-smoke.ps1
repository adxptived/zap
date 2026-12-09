param(
    [Parameter(Mandatory=$true)][string]$ZapwExe,
    [switch]$Recycle
)
$ErrorActionPreference = 'Stop'
$exe = (Resolve-Path -LiteralPath $ZapwExe).ProviderPath
$root = Join-Path ([IO.Path]::GetTempPath()) ('zap-status-smoke-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $root | Out-Null
$selected = Join-Path $root 'selected.txt'
$control = Join-Path $root 'control.txt'
[IO.File]::WriteAllText($selected, 'selected')
[IO.File]::WriteAllText($control, 'control')
$env:ZAP_TRACE = '1'
try {
    $args = @('--yes', '--no-size-preview', '--', $selected)
    if ($Recycle) { $args = @('--yes', '--recycle', '--no-size-preview', '--', $selected) }
    $p = Start-Process -FilePath $exe -ArgumentList $args -PassThru -WindowStyle Hidden
    $deadline = [Diagnostics.Stopwatch]::StartNew()
    $seenStatus = $false
    do {
        Get-Process zapw -ErrorAction SilentlyContinue | ForEach-Object {
            if ($_.MainWindowHandle -ne 0) { $seenStatus = $true }
        }
        if (!(Test-Path -LiteralPath $selected)) { break }
        Start-Sleep -Milliseconds 50
    } while ($deadline.Elapsed.TotalSeconds -lt 30)
    if (Test-Path -LiteralPath $selected) { throw 'selected item was not removed before timeout' }
    if (!(Test-Path -LiteralPath $control)) { throw 'control item was modified' }
    if ($p -and !$p.HasExited) { $p.WaitForExit(5000) | Out-Null }
    [pscustomobject]@{ selected_removed = $true; control_preserved = $true; status_window_seen = $seenStatus; recycle = [bool]$Recycle }
} finally {
    Remove-Item Env:ZAP_TRACE -ErrorAction SilentlyContinue
    if (Test-Path -LiteralPath $root) { Remove-Item -LiteralPath $root -Recurse -Force }
}
