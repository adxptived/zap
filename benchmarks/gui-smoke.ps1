param([Parameter(Mandatory=$true)][string]$ZapGuiExe)
$ErrorActionPreference = 'Stop'
$exe = (Resolve-Path -LiteralPath $ZapGuiExe).ProviderPath
foreach ($screen in @('Home', 'Settings')) {
    $parameters = @{ FilePath = $exe; PassThru = $true }
    if ($screen -eq 'Settings') { $parameters.ArgumentList = @('--settings') }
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
