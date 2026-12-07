param(
    [Parameter(Mandatory=$true)][string]$ZapExe,
    [ValidateSet('tree','explorer-files')][string]$Scenario = 'tree',
    [ValidateRange(1, 1000000)][int]$Count = 4000,
    [ValidateRange(1, 1000000)][int]$Files = 7400,
    [ValidateRange(1, 100)][int]$Runs = 3,
    [ValidateRange(0, 10485760)][int]$BytesPerFile = 0,
    [ValidateRange(1, 10000)][int]$Directories = 1,
    [ValidateSet('low','balanced','fast')][string[]]$Impact = @('low','balanced','fast'),
    [switch]$DryRun
)
$ErrorActionPreference = 'Stop'
$exe = (Resolve-Path -LiteralPath $ZapExe).ProviderPath
$repo = Split-Path $PSScriptRoot -Parent
$commit = git -C $repo rev-parse --short HEAD
$version = & $exe --version | Out-String
$hash = (Get-FileHash -LiteralPath $exe).Hash
$build = [Environment]::OSVersion.Version.ToString()

if ($Scenario -eq 'explorer-files') {
  $root = Join-Path ([IO.Path]::GetTempPath()) ('zap-bench-' + [Guid]::NewGuid().ToString('N'))
  New-Item -ItemType Directory -Path $root | Out-Null
  try {
    $rng = [Random]::new(42)
    $allPaths = New-Object System.Collections.Generic.List[string] ($Count + 10)
    for ($d = 0; $d -lt 10; $d++) {
      $sub = [IO.Directory]::CreateDirectory((Join-Path $root "sub$d")).FullName
      $allPaths.Add($sub)
    }
    for ($i = 0; $i -lt $Count; $i++) {
      $size = $rng.Next(1024, 10241)
      $buf = New-Object byte[] $size
      $rng.NextBytes($buf)
      $filePath = Join-Path $root "f$i.bin"
      [IO.File]::WriteAllBytes($filePath, $buf)
      $allPaths.Add($filePath)
    }
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $batchSize = 250
    for ($offset = 0; $offset -lt $allPaths.Count; $offset += $batchSize) {
      $take = [math]::Min($batchSize, $allPaths.Count - $offset)
      $batch = $allPaths.GetRange($offset, $take)
      $argList = @('--yes', '--no-journal', '--no-size-preview', '--impact', 'balanced', '--') + $batch
      & $exe @argList
      if ($LASTEXITCODE -ne 0) {
        throw "zap exited with code $LASTEXITCODE at offset $offset"
      }
    }
    $sw.Stop()
    $remaining = @(Get-ChildItem -LiteralPath $root -Force).Count
    if ($remaining -ne 0) {
      throw "Expected 0 remaining entries in $root, found $remaining"
    }
    Write-Output ("explorer-files: count={0} subdirs=10 wall_ms={1:F1}" -f $Count, $sw.Elapsed.TotalMilliseconds)
  } finally {
    if (Test-Path -LiteralPath $root) { Remove-Item -LiteralPath $root -Recurse -Force }
  }
  return
}

$out = Join-Path (Get-Location) ('zap-benchmark-' + [Guid]::NewGuid().ToString('N') + '.csv')
$payload = New-Object byte[] $BytesPerFile
[Random]::new(42).NextBytes($payload)
for ($run = 0; $run -lt $Runs; $run++) {
  for ($offset = 0; $offset -lt $Impact.Length; $offset++) {
    $profile = $Impact[($run + $offset) % $Impact.Length]
    $root = Join-Path ([IO.Path]::GetTempPath()) ('zap-bench-' + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $root | Out-Null
    try {
      $folders = @($root)
      for ($i = 1; $i -lt $Directories; $i++) {
        $folders += [IO.Directory]::CreateDirectory((Join-Path $root "d$i")).FullName
      }
      for ($i = 0; $i -lt $Files; $i++) {
        [IO.File]::WriteAllBytes((Join-Path $folders[$i % $Directories] "f$i"), $payload)
      }
      $mode = if ($DryRun) { '--dry-run' } else { '--yes' }
      $sw = [Diagnostics.Stopwatch]::StartNew()
      $process = Start-Process -FilePath $exe -ArgumentList @($mode, '--no-journal', '--no-size-preview', '--impact', $profile, '--', ('"{0}"' -f $root)) -PassThru -NoNewWindow
      try {
        $null = $process.Handle
        $peakRss = $null
        while (!$process.WaitForExit(25)) {
          try {
            $process.Refresh()
            $peakRss = [math]::Max([long]$peakRss, $process.PeakWorkingSet64)
          } catch { if (!$process.HasExited) { throw } }
        }
        $sw.Stop()
        $exitCode = $process.ExitCode
        $cpuMs = try { $process.TotalProcessorTime.TotalMilliseconds } catch { $null }
      } finally { $process.Dispose() }
      $correct = if ($DryRun) {
        @(Get-ChildItem -LiteralPath $root -Recurse -File).Count -eq $Files
      } else { !(Test-Path -LiteralPath $root) }
      [pscustomobject]@{
        version = $version.Trim(); commit = $commit; exe_sha256 = $hash; windows_build = $build
        run = $run + 1; profile = $profile; mode = $mode; files = $Files; bytes_per_file = $BytesPerFile
        directories = $Directories; elapsed_ms = $sw.Elapsed.TotalMilliseconds; exit_code = $exitCode
        entries_per_sec = [math]::Round(($Files + $Directories) / $sw.Elapsed.TotalSeconds, 2)
        cpu_ms = $cpuMs; peak_rss_bytes = $peakRss; correct = $correct
      } | Export-Csv -Append -NoTypeInformation -LiteralPath $out -Encoding utf8
      if (!$correct -or $exitCode -ne 0) { throw 'Zap did not produce the expected benchmark result' }
    } finally {
      if (Test-Path -LiteralPath $root) { Remove-Item -LiteralPath $root -Recurse -Force }
    }
  }
}
Write-Output $out
