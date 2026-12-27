<#
.SYNOPSIS
    Reproducible synthetic deletion benchmark comparing Zap against Windows
    built-in tools (rd, Remove-Item, robocopy), GNU rm, Node.js fs.rmSync,
    and Python shutil.rmtree — including Read-Only files and Peak RAM.

.DESCRIPTION
    Generates 100% synthetic disposable datasets strictly under %TEMP% and
    never touches any user data. Runs alternating iterations per tool with
    live progress, median wall-clock times (ms), and peak working set (MiB).
#>
param(
    [int]$Runs = 3,
    [string]$ZapExe = (Join-Path $PSScriptRoot "..\target\release\zap.exe"),
    [string]$OutJson = "",
    [string[]]$OnlyScenarios = @()
)

$ErrorActionPreference = 'Stop'

if (-not (Test-Path $ZapExe)) {
    throw "Release zap.exe not found at $ZapExe. Run: cargo build --release --bin zap"
}

Add-Type -TypeDefinition @"
using System;
using System.Diagnostics;
using System.IO;
using System.Threading;
using System.Threading.Tasks;

public static class SynthFixture {
    private static byte[] MakeBuf(int size, byte seed) {
        byte[] b = new byte[size];
        for (int i = 0; i < b.Length; i++) b[i] = (byte)((i + seed) % 251);
        return b;
    }

    public static void CreateFlat(string root, int files, int bytesPerFile) {
        Directory.CreateDirectory(root);
        byte[] buf = MakeBuf(bytesPerFile, 7);
        Parallel.For(0, files, new ParallelOptions { MaxDegreeOfParallelism = 2 }, f => {
            File.WriteAllBytes(Path.Combine(root, "f" + f + ".bin"), buf);
        });
    }

    public static void CreateGrid(string root, int dirs, int filesPerDir, int bytesPerFile) {
        Directory.CreateDirectory(root);
        byte[] buf = MakeBuf(bytesPerFile, 13);
        Parallel.For(0, dirs, new ParallelOptions { MaxDegreeOfParallelism = 2 }, d => {
            string sub = Path.Combine(root, "d" + d);
            Directory.CreateDirectory(sub);
            for (int f = 0; f < filesPerDir; f++) {
                File.WriteAllBytes(Path.Combine(sub, "f" + f + ".bin"), buf);
            }
        });
    }

    public static void CreateReadOnlyGrid(string root, int dirs, int filesPerDir, int bytesPerFile) {
        Directory.CreateDirectory(root);
        byte[] buf = MakeBuf(bytesPerFile, 19);
        Parallel.For(0, dirs, new ParallelOptions { MaxDegreeOfParallelism = 2 }, d => {
            string sub = Path.Combine(root, "obj_" + d);
            Directory.CreateDirectory(sub);
            for (int f = 0; f < filesPerDir; f++) {
                string p = Path.Combine(sub, "ro_" + f + ".pack");
                File.WriteAllBytes(p, buf);
                File.SetAttributes(p, FileAttributes.ReadOnly);
            }
        });
    }

    public static void CreateMixedBuildTree(string root, int dirs, int filesPerDir) {
        Directory.CreateDirectory(root);
        byte[][] bufs = new byte[][] {
            MakeBuf(1024, 1),
            MakeBuf(8192, 2),
            MakeBuf(32768, 3),
            MakeBuf(65536, 4)
        };
        Parallel.For(0, dirs, new ParallelOptions { MaxDegreeOfParallelism = 2 }, d => {
            string sub = Path.Combine(root, "crate_" + d);
            Directory.CreateDirectory(sub);
            for (int f = 0; f < filesPerDir; f++) {
                File.WriteAllBytes(Path.Combine(sub, "obj_" + f + ".o"), bufs[f % bufs.Length]);
            }
        });
    }

    public static void CreateDeepNested(string root, int trees, int depth, int filesPerLevel) {
        Directory.CreateDirectory(root);
        byte[] buf = MakeBuf(1024, 29);
        Parallel.For(0, trees, new ParallelOptions { MaxDegreeOfParallelism = 2 }, t => {
            string cur = Path.Combine(root, "t" + t);
            for (int lvl = 0; lvl < depth; lvl++) {
                cur = Path.Combine(cur, "l" + lvl);
                Directory.CreateDirectory(cur);
                for (int f = 0; f < filesPerLevel; f++) {
                    File.WriteAllBytes(Path.Combine(cur, "n" + f + ".txt"), buf);
                }
            }
        });
    }

    public static double[] RunMeasuredProcess(string fileName, string arguments) {
        var psi = new ProcessStartInfo {
            FileName = fileName,
            Arguments = arguments,
            UseShellExecute = false,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            CreateNoWindow = true
        };
        long peakBytes = 0;
        var sw = Stopwatch.StartNew();
        using (var p = Process.Start(psi)) {
            while (!p.WaitForExit(15)) {
                try {
                    p.Refresh();
                    if (p.PeakWorkingSet64 > peakBytes) peakBytes = p.PeakWorkingSet64;
                } catch {}
            }
            try {
                p.Refresh();
                if (p.PeakWorkingSet64 > peakBytes) peakBytes = p.PeakWorkingSet64;
            } catch {}
            sw.Stop();
            return new double[] { sw.Elapsed.TotalMilliseconds, peakBytes / (1024.0 * 1024.0), p.ExitCode };
        }
    }
}
"@

function Get-Median([double[]]$Values) {
    $sorted = @($Values | Sort-Object)
    $n = $sorted.Count
    if ($n -eq 0) { return 0.0 }
    if ($n % 2 -eq 1) { return [math]::Round($sorted[[int][math]::Floor($n / 2)], 1) }
    return [math]::Round(($sorted[($n / 2) - 1] + $sorted[$n / 2]) / 2.0, 1)
}

$rmExe = @("C:\Apps\Git\usr\bin\rm.exe", "C:\Program Files\Git\usr\bin\rm.exe") | Where-Object { Test-Path $_ } | Select-Object -First 1
$nodeCmd = Get-Command node -ErrorAction SilentlyContinue
$nodeExe = if ($nodeCmd) { $nodeCmd.Source } else { $null }
$pythonCmd = Get-Command python -ErrorAction SilentlyContinue
$pythonExe = if ($pythonCmd) { $pythonCmd.Source } else { $null }
$robocopyCmd = Get-Command robocopy -ErrorAction SilentlyContinue
$robocopyExe = if ($robocopyCmd) { $robocopyCmd.Source } else { $null }
$pwshExe = (Get-Command powershell -ErrorAction SilentlyContinue).Source

$benchRoot = Join-Path $env:TEMP "zap-bench-suite-$(Get-Random)"
$emptyDir = Join-Path $benchRoot "_empty_mirror"
New-Item -ItemType Directory -Force -Path $emptyDir | Out-Null

function Invoke-ToolDelete {
    param([string]$Tool, [string]$Target, [bool]$ReadOnlyMode = $false)
    $res = switch ($Tool) {
        "zap-default"        { [SynthFixture]::RunMeasuredProcess($ZapExe, "--yes --no-journal `"$Target`"") }
        "zap-fast"           { [SynthFixture]::RunMeasuredProcess($ZapExe, "--yes --no-journal --impact fast `"$Target`"") }
        "zap-instant-vacate" { [SynthFixture]::RunMeasuredProcess($ZapExe, "--yes --no-journal --instant-vacate `"$Target`"") }
        "rd" {
            if ($ReadOnlyMode) {
                # rd /s /q alone cannot remove ReadOnly files on Windows; attrib -r /s is required first
                [SynthFixture]::RunMeasuredProcess("cmd.exe", "/c attrib -r `"$Target\*`" /s /d >nul 2>&1 & rd /s /q `"$Target`"")
            } else {
                [SynthFixture]::RunMeasuredProcess("cmd.exe", "/c rd /s /q `"$Target`"")
            }
        }
        "pwsh-remove-item"   { [SynthFixture]::RunMeasuredProcess($pwshExe, "-NoProfile -Command `"Remove-Item -LiteralPath '$Target' -Recurse -Force`"") }
        "gnu-rm"             { [SynthFixture]::RunMeasuredProcess($rmExe, "-rf `"$Target`"") }
        "robocopy-mir"       { [SynthFixture]::RunMeasuredProcess("cmd.exe", "/c robocopy `"$emptyDir`" `"$Target`" /MIR /MT:8 /NFL /NDL /NJH /NJS /NP /R:0 /W:0 >nul & rd /s /q `"$Target`"") }
        "node-rmSync"        { [SynthFixture]::RunMeasuredProcess($nodeExe, "-e `"require('fs').rmSync(process.argv[1], { recursive: true, force: true })`" `"$Target`"") }
        "python-rmtree"      {
            if ($ReadOnlyMode) {
                [SynthFixture]::RunMeasuredProcess($pythonExe, "-c `"import os, stat, shutil, sys; shutil.rmtree(sys.argv[1], onexc=lambda fn, p, e: (os.chmod(p, stat.S_IWRITE), fn(p)))\`" `"$Target`"")
            } else {
                [SynthFixture]::RunMeasuredProcess($pythonExe, "-c `"import shutil, sys; shutil.rmtree(sys.argv[1])`" `"$Target`"")
            }
        }
        default { throw "Unknown tool: $Tool" }
    }
    if (Test-Path $Target) {
        # Clean up if a tool failed on read-only, and mark as failed (-1)
        & $ZapExe --yes --no-journal $Target | Out-Null
        return @{ Ms = -1.0; PeakMiB = [math]::Round($res[1], 1); Failed = $true }
    }
    return @{ Ms = $res[0]; PeakMiB = [math]::Round($res[1], 1); Failed = $false }
}

$tools = [System.Collections.Generic.List[string]]::new()
$tools.Add("zap-default")
$tools.Add("zap-fast")
$tools.Add("rd")
$tools.Add("pwsh-remove-item")
if ($rmExe) { $tools.Add("gnu-rm") }
if ($robocopyExe) { $tools.Add("robocopy-mir") }
if ($nodeExe) { $tools.Add("node-rmSync") }
if ($pythonExe) { $tools.Add("python-rmtree") }

$scenarios = @(
    @{
        Id = "node_modules_like"
        Title = "Small files / node_modules-like (2,000 dirs x 10 files x 2 KB = 20,000 files, 40 MB)"
        Files = 20000
        ReadOnly = $false
        Create = { param($p) [SynthFixture]::CreateGrid($p, 2000, 10, 2048) }
    },
    @{
        Id = "readonly_git_objects"
        Title = "Read-Only files / .git/objects-like (100 dirs x 50 ReadOnly files x 2 KB = 5,000 files)"
        Files = 5000
        ReadOnly = $true
        Create = { param($p) [SynthFixture]::CreateReadOnlyGrid($p, 100, 50, 2048) }
    },
    @{
        Id = "target_mixed"
        Title = "Mixed build tree / target-like (200 dirs x 50 files, 1-64 KB = 10,000 files, ~260 MB)"
        Files = 10000
        ReadOnly = $false
        Create = { param($p) [SynthFixture]::CreateMixedBuildTree($p, 200, 50) }
    },
    @{
        Id = "flat_large"
        Title = "Single large flat folder (10,000 files x 2 KB = 20 MB)"
        Files = 10000
        ReadOnly = $false
        Create = { param($p) [SynthFixture]::CreateFlat($p, 10000, 2048) }
    },
    @{
        Id = "deep_nested"
        Title = "Deep nested hierarchy (50 trees x 20 levels x 10 files x 1 KB = 10,000 files)"
        Files = 10000
        ReadOnly = $false
        Create = { param($p) [SynthFixture]::CreateDeepNested($p, 50, 20, 10) }
    },
    @{
        Id = "large_binaries"
        Title = "Large binary files (10 dirs x 20 files x 2 MB = 200 files, 400 MB)"
        Files = 200
        ReadOnly = $false
        Create = { param($p) [SynthFixture]::CreateGrid($p, 10, 20, 2097152) }
    }
)

if ($OnlyScenarios.Count -gt 0) {
    $scenarios = $scenarios | Where-Object { $OnlyScenarios -contains $_.Id }
}

$allResults = @()

try {
    foreach ($sc in $scenarios) {
        Write-Host "`n=== $($sc.Title) ==="
        $samplesMs = @{}; $samplesMem = @{}
        foreach ($t in $tools) { $samplesMs[$t] = @(); $samplesMem[$t] = @() }

        for ($r = 1; $r -le $Runs; $r++) {
            $order = @($tools)
            if ($r % 2 -eq 0) { [array]::Reverse($order) }
            foreach ($t in $order) {
                $target = Join-Path $benchRoot "$($sc.Id)_${t}_r$r"
                & $sc.Create $target
                $res = Invoke-ToolDelete -Tool $t -Target $target -ReadOnlyMode $sc.ReadOnly
                if ($res.Failed) {
                    Write-Host ("  [run {0}/{1}] {2,-18} : FAILED (leftover files)" -f $r, $Runs, $t)
                } else {
                    $samplesMs[$t] += $res.Ms
                    $samplesMem[$t] += $res.PeakMiB
                    Write-Host ("  [run {0}/{1}] {2,-18} : {3,8:N1} ms  (peak RAM: {4,5:N1} MiB)" -f $r, $Runs, $t, $res.Ms, $res.PeakMiB)
                }
            }
        }

        Write-Host "  --- Medians ---"
        $medians = [ordered]@{}; $peakRam = [ordered]@{}
        foreach ($t in $tools) {
            $m = Get-Median $samplesMs[$t]
            $mem = Get-Median $samplesMem[$t]
            $medians[$t] = $m
            $peakRam[$t] = $mem
            $fps = if ($m -gt 0) { [math]::Round($sc.Files / ($m / 1000.0), 0) } else { 0 }
            Write-Host ("  {0,-18} : {1,8:N1} ms  ({2,7:N0} files/s, peak RAM: {3,5:N1} MiB)" -f $t, $m, $fps, $mem)
        }

        $allResults += [ordered]@{
            id = $sc.Id
            title = $sc.Title
            files = $sc.Files
            runs = $Runs
            medians_ms = $medians
            peak_ram_mib = $peakRam
        }
    }

    if ($OutJson) {
        $report = [ordered]@{
            generated_at = (Get-Date -Format "o")
            runs_per_tool = $Runs
            tools = @($tools)
            results = $allResults
        }
        $report | ConvertTo-Json -Depth 6 | Set-Content -Path $OutJson -Encoding UTF8
        Write-Host "`nSaved JSON report to $OutJson"
    }
}
finally {
    if (Test-Path $benchRoot) {
        & $ZapExe --yes --no-journal $benchRoot | Out-Null
    }
}
