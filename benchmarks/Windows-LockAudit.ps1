# Windows PowerShell 5.1+ or PowerShell 7 on a disposable Windows test system.
# Use ONLY your own reviewed build. No Explorer registration or elevation.
# This program creates, locks, and removes synthetic test files. There is NO
# parameter for a target directory. It leaves its private logs and sentinels.
[CmdletBinding()]
param([Parameter(Mandatory=$true)][string]$ZapExe)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) { throw 'Windows only.' }
$exe = Get-Item -LiteralPath $ZapExe -Force
if ($exe.PSIsContainer -or $exe.Name -ne 'zap.exe' -or
    ($exe.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
    throw 'Use a locally built zap.exe, not a link.'
}
$nonce = [Guid]::NewGuid().ToString('N')
$root = Join-Path ([IO.Path]::GetTempPath()) ("zap-lock-audit-" + $nonce)
# No -Force: a preexisting fixture path is never reused.
[void](New-Item -ItemType Directory -Path $root)
Write-Host ("Fresh test folder: " + $root)
function Assert-Ordinary([string]$p) {
    if ([IO.File]::GetAttributes($p) -band [IO.FileAttributes]::ReparsePoint) {
        throw 'Fixture replaced by a reparse point. Refusing to continue.'
    }
}
function Write-Fresh([string]$p, [string]$value) {
    $f = [IO.File]::Open($p, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
    try {
        $buf = [Text.Encoding]::UTF8.GetBytes($value)
        $f.Write($buf,0,$buf.Length)
    } finally { $f.Dispose() }
}
function Invoke-Fixture([string]$work, [string]$profileDir, [string[]]$items, [string]$stage) {
    Assert-Ordinary $root
    Assert-Ordinary $work
    Assert-Ordinary $profileDir
    if ($items.Count -eq 0 -or ([IO.Path]::GetDirectoryName($work) -ne $root)) { throw 'Invalid fixture.' }
    foreach ($item in $items) {
        # The arguments have NO caller-provided paths or switches.
        if ($item -notmatch '^(free-\d+\.tmp|busy-\d+\.tmp|partial|partial\\inner\.tmp)$') {
            throw 'Unknown fixture target.'
        }
        if ($item.Contains('\')) { Assert-Ordinary (Join-Path $work 'partial') }
        Assert-Ordinary (Join-Path $work $item)
    }
    $si = New-Object System.Diagnostics.ProcessStartInfo
    $si.UseShellExecute = $false
    $si.CreateNoWindow = $true
    $si.FileName = $exe.FullName
    $si.WorkingDirectory = $work
    $si.Arguments = '--yes --no-journal --silent -- ' + ($items -join ' ')
    $si.RedirectStandardOutput = $true
    $si.RedirectStandardError = $true
    foreach ($name in @('APPDATA','LOCALAPPDATA','TEMP','TMP')) {
        $si.EnvironmentVariables[$name] = $profileDir
    }
    $si.EnvironmentVariables['ZAP_HEADLESS'] = '1'
    $proc = [Diagnostics.Process]::Start($si)
    try {
        $outRead = $proc.StandardOutput.ReadToEndAsync()
        $errRead = $proc.StandardError.ReadToEndAsync()
        $proc.WaitForExit()
        $text = $outRead.Result + [Environment]::NewLine + $errRead.Result
        Write-Fresh (Join-Path $profileDir ($stage + '.txt')) $text
        return [pscustomobject]@{Code=$proc.ExitCode; Text=$text}
    } finally { $proc.Dispose() }
}
foreach ($scenario in @('partial77','all33')) {
    $isPartial = $scenario -eq 'partial77'
    $work = Join-Path $root $scenario
    $profileDir = Join-Path $root ($scenario + '-profile')
    [void](New-Item -ItemType Directory -Path $work)
    [void](New-Item -ItemType Directory -Path $profileDir)
    $keep = Join-Path $work 'unselected.txt'
    Write-Fresh $keep $nonce
    $held = New-Object 'System.Collections.Generic.List[System.IDisposable]'
    $selected = @()
    $locked = @()
    $free = @()
    $n = if ($isPartial) { 35 } else { 33 }
    if ($isPartial) {
        for ($i=0; $i -lt 41; $i++) { $free += "free-$i.tmp" }
        foreach ($f in $free) { Write-Fresh (Join-Path $work $f) $nonce }
        $selected += $free
        $sub = Join-Path $work 'partial'
        [void](New-Item -ItemType Directory -Path $sub)
        Write-Fresh (Join-Path $sub 'released.txt') $nonce
        $selected += 'partial'
        $locked += 'partial\inner.tmp'
    }
    for ($i=0; $i -lt $n; $i++) { $locked += "busy-$i.tmp"; $selected += "busy-$i.tmp" }
    try {
        foreach ($file in $locked) {
            $path = Join-Path $work $file
            Write-Fresh $path $nonce
            $held.Add([IO.File]::Open($path,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::None))
        }
        $first = Invoke-Fixture $work $profileDir $selected 'held'
        $expected = "$($locked.Count) path(s) failed out of $($selected.Count)"
        if ($first.Code -ne 1 -or !$first.Text.Contains($expected)) {
            throw "Unexpected CLI result. Expected $expected, rc=1. See held.txt"
        }
    } finally {
        foreach ($handle in $held) { $handle.Dispose() }
    }
    foreach ($f in $free) {
        if (Test-Path -LiteralPath (Join-Path $work $f)) { throw 'Unlocked fixture still present.' }
    }
    foreach ($f in $locked) {
        $p = Join-Path $work $f
        Assert-Ordinary $p
        if ([IO.File]::ReadAllText($p) -ne $nonce) { throw 'Blocked item changed. No retry.' }
    }
    $logs = @([IO.Directory]::GetFiles($profileDir,'zap-errors-*.log'))
    if ($logs.Count -ne 1) { throw 'Expected exactly one error log, within the isolated profile.' }
    $errors = [IO.File]::ReadAllText($logs[0])
    if ($errors -notmatch '\(os error (32|33)\)') { throw 'Sharing error missing.' }
    if ($isPartial) {
        if ((Test-Path -LiteralPath (Join-Path $sub 'released.txt')) -or
            !$errors.Contains('inner.tmp') -or $errors.Contains('some entries inside directory failed') -or
            $errors -notmatch '\[zap-dir-v1:32=(1;33=0|0;33=1);5=0;other=0\]') {
            throw 'Nested cause was lost or miscounted.'
        }
        $late = Join-Path $sub 'arrived-later.txt'
        Write-Fresh $late $nonce
    }
    # Independent, explicit second run on *only* the synthetic held files:
    # never target a directory again or resubmit successful or unknown names.
    $second = Invoke-Fixture $work $profileDir $locked 'released'
    if ($second.Code -ne 0) { throw 'Released fixture did not complete.' }
    foreach ($f in $locked) {
        if (Test-Path -LiteralPath (Join-Path $work $f)) { throw 'Released fixture still present.' }
    }
    if (([IO.File]::ReadAllText($keep) -ne $nonce) -or
        ($isPartial -and ([IO.File]::ReadAllText($late) -ne $nonce))) {
        throw 'Unselected sentinel was changed.'
    }
    Write-Host ("PASS " + $scenario + ': held=' + $locked.Count + ', released=' + $locked.Count + ', sentinels unchanged.')
}
Write-Host 'No automatic cleanup. Inspect the two profiles and sentinels in the printed new test folder.'
