param(
    [Parameter(Mandatory=$true)][string]$Root,
    [Parameter(Mandatory=$true)][string[]]$Selected,
    [string]$VerbText = 'Quick delete'
)
$ErrorActionPreference = 'Stop'
$shell = New-Object -ComObject Shell.Application
$parent = Split-Path -LiteralPath $Selected[0] -Parent
$folder = $shell.Namespace($parent)
if ($null -eq $folder) { throw "Shell namespace unavailable: $parent" }
foreach ($path in $Selected) {
    $item = $folder.ParseName((Split-Path -Leaf -LiteralPath $path))
    if ($null -eq $item) { throw "Shell item unavailable: $path" }
    $verbs = @($item.Verbs())
    $verb = $verbs | Where-Object { $_.Name -replace '&','' -like "*$VerbText*" } | Select-Object -First 1
    if ($null -eq $verb) { throw "Registered shell verb not found for $path. Available: $($verbs.Name -join ', ')" }
    $verb.DoIt()
}
[pscustomobject]@{ accepted = $true; count = $Selected.Count; parent = $parent }
