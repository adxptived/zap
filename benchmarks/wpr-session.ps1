param(
    [Parameter(Mandatory=$true)][ValidateSet('start','stop')][string]$Action,
    [Parameter(Mandatory=$true)][string]$Output,
    [string]$Profile = ''
)
$ErrorActionPreference = 'Stop'
if (!(Get-Command wpr.exe -ErrorAction SilentlyContinue)) { throw 'wpr.exe is required for WPR collection' }
if ($Action -eq 'start') {
    if ($Profile) { & wpr.exe -start $Profile!CSWITCH_1 -filemode } else { & wpr.exe -start CPU -filemode }
    if ($LASTEXITCODE -ne 0) { throw "wpr start failed: $LASTEXITCODE" }
} else {
    $dir = Split-Path -Parent $Output
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    & wpr.exe -stop $Output
    if ($LASTEXITCODE -ne 0) { throw "wpr stop failed: $LASTEXITCODE" }
    if (!(Test-Path -LiteralPath $Output)) { throw "WPR did not produce $Output" }
}
