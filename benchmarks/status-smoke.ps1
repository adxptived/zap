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
$oldTrace = $env:ZAP_TRACE
$viewer = Join-Path (Split-Path $exe) 'zapg.exe'
if (!(Test-Path -LiteralPath $viewer)) { throw "Missing HUD viewer: $viewer" }
$env:ZAP_TRACE = '1'
try {
    $before = @(Get-Process zapg -ErrorAction SilentlyContinue | ForEach-Object Id)
    $workerArgs = @('--yes', '--no-journal', '--no-size-preview')
    if ($Recycle) { $workerArgs += '--recycle' }
    $workerArgs += @('--', ('"' + $selected + '"'))
    $p = Start-Process -FilePath $exe -ArgumentList $workerArgs -PassThru -WindowStyle Hidden
    $deadline = [Diagnostics.Stopwatch]::StartNew()
    $seenStatus = $false
    do {
        Get-Process zapg -ErrorAction SilentlyContinue | Where-Object {
            $_.Id -notin $before -and $_.Path -eq $viewer
        } | ForEach-Object {
            if ($_.MainWindowHandle -ne 0) { $seenStatus = $true }
        }
        if (!(Test-Path -LiteralPath $selected) -and ($seenStatus -or $deadline.Elapsed.TotalSeconds -ge 5)) { break }
        Start-Sleep -Milliseconds 50
    } while ($deadline.Elapsed.TotalSeconds -lt 30)
    if (Test-Path -LiteralPath $selected) { throw 'selected item was not removed before timeout' }
    if ([IO.File]::ReadAllText($control) -ne 'control') { throw 'control item was modified' }
    if ($p -and !$p.HasExited) { $p.WaitForExit(5000) | Out-Null }
    [pscustomobject]@{ selected_removed = $true; control_preserved = $true; status_window_seen = $seenStatus; recycle = [bool]$Recycle }
} finally {
    $env:ZAP_TRACE = $oldTrace
    if (Test-Path -LiteralPath $root) { Remove-Item -LiteralPath $root -Recurse -Force }
}
