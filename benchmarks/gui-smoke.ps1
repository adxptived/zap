param([Parameter(Mandatory=$true)][string]$ZapGuiExe, [switch]$CheckExplorer)
$ErrorActionPreference = 'Stop'
$exe = (Resolve-Path -LiteralPath $ZapGuiExe).ProviderPath
# Preview uses a fixture created by this process; no shell verbs or menu changes.
$fixture = [IO.Path]::GetTempFileName()
try {
[IO.File]::WriteAllText($fixture, 'zap-preview-fixture')
foreach ($screen in @('Home', 'Settings', 'Preview')) {
    $parameters = @{ FilePath = $exe; PassThru = $true }
    if ($screen -eq 'Settings') { $parameters.ArgumentList = @('--settings') }
    if ($screen -eq 'Preview') { $parameters.ArgumentList = @('--dry-run','--no-journal',('"' + $fixture + '"')) }
    $p = Start-Process @parameters
    try {
        $deadline = [Diagnostics.Stopwatch]::StartNew()
        do {
            $p.Refresh()
            if ($p.HasExited) { throw "$screen exited before opening (code $($p.ExitCode))" }
            if ($p.MainWindowHandle -ne 0) { break }
            Start-Sleep -Milliseconds 50
        } while ($deadline.Elapsed.TotalSeconds -lt 10)
        if ($p.MainWindowHandle -eq 0) { throw "$screen did not open a window" }
        if (!$p.CloseMainWindow() -or !$p.WaitForExit(5000) -or $p.ExitCode -ne 0) {
            throw "$screen did not close normally"
        }
        Write-Output "$screen opened and closed normally"
    } finally {
        if (!$p.HasExited) { $p.Kill(); $p.WaitForExit() }
        $p.Dispose()
    }
}

# Optional read-only enumeration. Does not install or invoke any shell action.
if ($CheckExplorer) {
    $shell = New-Object -ComObject Shell.Application
    $folder = $shell.Namespace([IO.Path]::GetDirectoryName($fixture))
    if ($null -eq $folder) { throw 'Explorer namespace unavailable' }
    $item = $folder.ParseName([IO.Path]::GetFileName($fixture))
    if ($null -eq $item) { throw 'Explorer could not find the temporary file' }
    $verbs = @($item.Verbs() | Where-Object { ($_.Name -replace '&','') -match 'Zap' })
    if ($verbs.Count -eq 0) { Write-Warning 'No visible Zap verb. Check installation, language, Shift and menu layout.' }
    else { Write-Output "Visible Zap verbs: $($verbs.Name -join ', ')" }
}
if ([IO.File]::ReadAllText($fixture) -ne 'zap-preview-fixture') { throw 'Preview changed the fixture' }
Write-Output 'Temporary file still intact'
} finally {
    if ([IO.File]::Exists($fixture)) { [IO.File]::Delete($fixture) }
}
