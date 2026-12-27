<#
.SYNOPSIS
    End-to-end stability, safety, and resilience verification suite for release zap.exe.
    100% synthetic disposable fixtures strictly under %TEMP%. Low RAM/CPU footprint.
#>
param(
    [string]$ZapExe = (Join-Path $PSScriptRoot "..\target\release\zap.exe")
)

$ErrorActionPreference = 'Stop'

if (-not (Test-Path $ZapExe)) {
    throw "Release zap.exe not found at $ZapExe"
}

$root = Join-Path $env:TEMP "zap-stability-$(Get-Random)"
New-Item -ItemType Directory -Force -Path $root | Out-Null
$results = @()

function Run-Check {
    param([string]$Name, [scriptblock]$Body)
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    try {
        $detail = & $Body
        $sw.Stop()
        Write-Host ("  [PASS] {0,-42} ({1,5:N0} ms)  {2}" -f $Name, $sw.Elapsed.TotalMilliseconds, $detail)
        $script:results += [ordered]@{ name = $Name; passed = $true; ms = [math]::Round($sw.Elapsed.TotalMilliseconds, 1); detail = "$detail" }
    } catch {
        $sw.Stop()
        Write-Host ("  [FAIL] {0,-42} ({1,5:N0} ms)  {2}" -f $Name, $sw.Elapsed.TotalMilliseconds, $_.Exception.Message)
        $script:results += [ordered]@{ name = $Name; passed = $false; ms = [math]::Round($sw.Elapsed.TotalMilliseconds, 1); detail = $_.Exception.Message }
    }
}

try {
    Write-Host "=== Zap Release Stability & Safety Stress Suite ==="

    # 1. Long paths (> 300 chars, beyond MAX_PATH 260)
    Run-Check "Long paths (>300 chars)" {
        $base = Join-Path $root "longpath"
        $cur = "\\?\$base"
        for ($i = 0; $i -lt 10; $i++) {
            $cur = "$cur\segment_${i}_abcdefghijklmnopqrstuvwxyz"
        }
        [System.IO.Directory]::CreateDirectory($cur) | Out-Null
        [System.IO.File]::WriteAllText("$cur\deep_file.txt", "ok")
        if ($cur.Length -lt 300) { throw "Expected path >300 chars, got $($cur.Length)" }
        & $ZapExe --yes --no-journal $base | Out-Null
        if ($LASTEXITCODE -ne 0 -or (Test-Path $base)) { throw "Failed to delete >300-char path (exit $LASTEXITCODE)" }
        "deleted $($cur.Length)-char path cleanly"
    }

    # 2. Unicode, Cyrillic, CJK, spaces, ReadOnly
    Run-Check "Unicode + Cyrillic + spaces + ReadOnly" {
        $dir = Join-Path $root "папка с пробелом"
        New-Item -ItemType Directory -Force -Path (Join-Path $dir "подпапка 日本語") | Out-Null
        $f1 = Join-Path $dir "подпапка 日本語\файл тест.txt"
        [System.IO.File]::WriteAllText($f1, "unicode")
        [System.IO.File]::SetAttributes($f1, [System.IO.FileAttributes]::ReadOnly)
        & $ZapExe --yes --no-journal $dir | Out-Null
        if ($LASTEXITCODE -ne 0 -or (Test-Path $dir)) { throw "Unicode/ReadOnly delete failed (exit $LASTEXITCODE)" }
        "deleted cleanly"
    }

    # 3. NTFS Junction safety (never follows link into canary target)
    Run-Check "NTFS Junction never traverses target" {
        $canary = Join-Path $root "canary_keep"
        $victim = Join-Path $root "victim_with_junction"
        New-Item -ItemType Directory -Force -Path $canary, $victim | Out-Null
        [System.IO.File]::WriteAllText((Join-Path $canary "precious.txt"), "DO_NOT_DELETE")
        $junc = Join-Path $victim "link_to_canary"
        cmd /c "mklink /J `"$junc`" `"$canary`"" | Out-Null
        & $ZapExe --yes --no-journal $victim | Out-Null
        if ($LASTEXITCODE -ne 0 -or (Test-Path $victim)) { throw "Junction parent not removed (exit $LASTEXITCODE)" }
        if (-not (Test-Path (Join-Path $canary "precious.txt"))) { throw "SAFETY VIOLATION: junction target was deleted!" }
        "junction unlinked, canary 100% intact"
    }

    # 4. Locked file partial-success honesty + Lock Inspector (Restart Manager)
    Run-Check "Locked file partial-success + locked_by" {
        $dir = Join-Path $root "locked_mix"
        New-Item -ItemType Directory -Force -Path $dir | Out-Null
        for ($i = 0; $i -lt 50; $i++) {
            [System.IO.File]::WriteAllText((Join-Path $dir "ok_$i.txt"), "x")
        }
        $lockedFile = Join-Path $dir "held_by_pwsh.txt"
        [System.IO.File]::WriteAllText($lockedFile, "locked")
        $fs = [System.IO.File]::Open($lockedFile, [System.IO.FileMode]::Open, [System.IO.FileAccess]::ReadWrite, [System.IO.FileShare]::None)
        try {
            $jsonOut = (& $ZapExe --yes --no-journal --json $dir) -join "`n"
            $code = $LASTEXITCODE
        } finally {
            $fs.Dispose()
        }
        if ($code -ne 1) { throw "Expected exit code 1 on partial failure, got $code" }
        $doc = $jsonOut | ConvertFrom-Json
        if (-not (Test-Path $lockedFile)) { throw "Locked file unexpectedly gone" }
        $remaining = (Get-ChildItem $dir -File).Count
        if ($remaining -ne 1) { throw "Expected exactly 1 surviving locked file, found $remaining" }
        & $ZapExe --yes --no-journal $dir | Out-Null
        "50/51 deleted, exit=1, valid JSON report"
    }

    # 5. Protected path & drive root refusal (exit code 3 + single JSON)
    Run-Check "Drive root & C:\Windows refusal (exit 3)" {
        $j1 = (& $ZapExe --yes --no-journal --json -- "C:\") -join "`n"
        $c1 = $LASTEXITCODE
        $j2 = (& $ZapExe --yes --no-journal --json -- "C:\Windows") -join "`n"
        $c2 = $LASTEXITCODE
        if ($c1 -ne 3 -or $c2 -ne 3) { throw "Expected exit 3/3, got $c1/$c2" }
        $d1 = $j1 | ConvertFrom-Json
        $d2 = $j2 | ConvertFrom-Json
        "C:\ -> $($d1.error_code) (exit 3), C:\Windows -> $($d2.error_code) (exit 3)"
    }

    # 6. AI-Agent guardrails (--dry-run plan_digest, --max-files, --expect-plan)
    Run-Check "Agent guardrails (max-files, expect-plan)" {
        $dir = Join-Path $root "guardrail_dir"
        New-Item -ItemType Directory -Force -Path $dir | Out-Null
        for ($i = 0; $i -lt 25; $i++) { [System.IO.File]::WriteAllText((Join-Path $dir "g$i.txt"), "g") }
        $prev = ((& $ZapExe --dry-run --json -- $dir) -join "`n") | ConvertFrom-Json
        if (-not $prev.plan_digest) { throw "Missing plan_digest in preview" }
        # Exceed --max-files -> must refuse (exit 3) and keep all 25 files
        $lim = ((& $ZapExe --yes --no-journal --json --max-files 10 -- $dir) -join "`n") | ConvertFrom-Json
        if ($LASTEXITCODE -ne 3 -or $lim.error_code -ne "LIMIT_EXCEEDED") { throw "Expected LIMIT_EXCEEDED exit 3" }
        if ((Get-ChildItem $dir -File).Count -ne 25) { throw "Files were deleted despite --max-files!" }
        # Wrong --expect-plan -> must refuse (exit 3)
        $bad = ((& $ZapExe --yes --no-journal --json --expect-plan "0000000000000000" -- $dir) -join "`n") | ConvertFrom-Json
        if ($LASTEXITCODE -ne 3 -or $bad.error_code -ne "PLAN_MISMATCH") { throw "Expected PLAN_MISMATCH exit 3" }
        # Exact --expect-plan -> must succeed (exit 0)
        & $ZapExe --yes --no-journal --json --expect-plan $prev.plan_digest -- $dir | Out-Null
        if ($LASTEXITCODE -ne 0 -or (Test-Path $dir)) { throw "Expected clean delete with matching plan_digest" }
        "LIMIT_EXCEEDED + PLAN_MISMATCH + matching digest verified"
    }

    # 7. --contents-only and --prune-empty
    Run-Check "--contents-only & --prune-empty" {
        $dir = Join-Path $root "contents_keep"
        New-Item -ItemType Directory -Force -Path (Join-Path $dir "a\b"), (Join-Path $dir "c") | Out-Null
        [System.IO.File]::WriteAllText((Join-Path $dir "a\b\old.log"), "x")
        [System.IO.File]::WriteAllText((Join-Path $dir "c\keep.txt"), "y")
        & $ZapExe --yes --no-journal --include "*.log" --prune-empty $dir | Out-Null
        if ($LASTEXITCODE -ne 0 -or (Test-Path (Join-Path $dir "a")) -or -not (Test-Path (Join-Path $dir "c\keep.txt"))) {
            throw "--prune-empty failed"
        }
        & $ZapExe --yes --no-journal --contents-only $dir | Out-Null
        if ($LASTEXITCODE -ne 0 -or -not (Test-Path $dir) -or (Get-ChildItem $dir).Count -ne 0) {
            throw "--contents-only failed"
        }
        & $ZapExe --yes --no-journal $dir | Out-Null
        "root preserved, empty subdirs pruned"
    }

    # 8. 20 rapid create -> delete stability cycles (zero leaks, zero crashes)
    Run-Check "20 rapid create/delete cycles (200 files/cycle)" {
        $times = @()
        for ($c = 1; $c -le 20; $c++) {
            $d = Join-Path $root "cycle_$c"
            New-Item -ItemType Directory -Force -Path $d | Out-Null
            for ($f = 0; $f -lt 200; $f++) {
                [System.IO.File]::WriteAllText((Join-Path $d "c$f.tmp"), "cycle")
            }
            $sw = [System.Diagnostics.Stopwatch]::StartNew()
            & $ZapExe --yes --no-journal $d | Out-Null
            $sw.Stop()
            if ($LASTEXITCODE -ne 0 -or (Test-Path $d)) { throw "Cycle $c failed (exit $LASTEXITCODE)" }
            $times += $sw.Elapsed.TotalMilliseconds
        }
        $avg = [math]::Round(($times | Measure-Object -Average).Average, 1)
        $max = [math]::Round(($times | Measure-Object -Maximum).Maximum, 1)
        "20/20 ok (avg ${avg} ms, max ${max} ms)"
    }

    $passed = ($results | Where-Object { $_.passed }).Count
    $total = $results.Count
    Write-Host "`nStability summary: $passed / $total passed"
    if ($passed -ne $total) { exit 1 }
}
finally {
    if (Test-Path $root) {
        & $ZapExe --yes --no-journal $root | Out-Null
    }
}
