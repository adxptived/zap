param(
    [Parameter(Mandatory=$true)][string]$Root,
    [Parameter(Mandatory=$true)][string[]]$Selected,
    [string]$VerbText = 'Zap: Delete permanently (no confirmation)'
)
$ErrorActionPreference = 'Stop'
$shell = New-Object -ComObject Shell.Application
$parent = [IO.Path]::GetDirectoryName($Selected[0])
$folder = $shell.Namespace($parent)
if ($null -eq $folder) { throw "Shell namespace unavailable: $parent" }
foreach ($path in $Selected) {
    $item = $folder.ParseName(([IO.Path]::GetFileName($path)))
    if ($null -eq $item) { throw "Shell item unavailable: $path" }
    $verbs = @($item.Verbs())
    $verb = $verbs | Where-Object { $_.Name -replace '&','' -eq $VerbText } | Select-Object -First 1
    if ($null -eq $verb) { throw "Registered shell verb not found for $path. Available: $($verbs.Name -join ', ')" }
    $verb.DoIt()
}
[pscustomobject]@{ accepted = $true; count = $Selected.Count; parent = $parent }
