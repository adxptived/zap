<#
.SYNOPSIS
 Captures native Explorer context-menu structure on disposable fixtures.
.EXAMPLE
 powershell.exe -NoProfile -STA -File .\benchmarks\Explorer-MenuAudit.ps1
.NOTES
 Requires interactive Windows and an already registered Zap version. Creates
 only a unique TEMP fixture and evidence. Does not write the registry, send
 input, use InvokePattern, activate verbs, or delete fixtures. Open menus only
 on the fixture and do not click Zap actions. Hover Zap to expose lazy UIA
 submenus. "Show more options" is the built-in Explorer surface, not a Zap action.
 Exit 2 means at least one capture stage was unobservable, not a missing command.
 The test observes only the current installed configuration. Rerun on prepared
 Windows 10/11 VM snapshots with alternate settings; this script never changes them.
#>
[CmdletBinding()]
param([ValidateRange(5,60)][int]$CaptureSeconds = 15, [switch]$SkipPrimary)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT') { throw 'Interactive Windows Explorer is required.' }
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
Add-Type @'
using System;
using System.Text;
using System.Runtime.InteropServices;
public static class ZapMenuCapture {
 [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
 [DllImport("user32.dll")] public static extern IntPtr GetWindow(IntPtr hwnd, uint action);
 [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
 [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hwnd);
 [DllImport("user32.dll")] public static extern int GetMenuItemCount(IntPtr menu);
 [DllImport("user32.dll")] public static extern IntPtr GetSubMenu(IntPtr menu, int i);
 [DllImport("user32.dll")] public static extern uint GetMenuState(IntPtr menu, uint i, uint flags);
 [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetMenuString(IntPtr m, uint p, StringBuilder buf, int n, uint flags);
 [DllImport("user32.dll")] public static extern IntPtr SendMessageTimeout(IntPtr window, uint msg, UIntPtr wp, IntPtr lp, uint flags, uint ms, out IntPtr result);
}
'@
$root = Join-Path ([IO.Path]::GetTempPath()) ('Zap-Explorer-Audit-' + [Guid]::NewGuid().ToString('N'))
[void][IO.Directory]::CreateDirectory($root)
[void][IO.Directory]::CreateDirectory((Join-Path $root 'folder-fixture'))
[IO.File]::WriteAllText((Join-Path $root 'file-fixture.txt'), 'Zap synthetic fixture')
[IO.File]::WriteAllText((Join-Path $root 'folder-fixture\child.txt'), 'Zap synthetic fixture')
$evidence = Join-Path $root 'explorer-menus.csv'
$notes = Join-Path $root 'explorer-audit.txt'
"Fixture: $root; Windows: $([Environment]::OSVersion.Version)" | Set-Content -LiteralPath $notes -Encoding UTF8
Start-Process (Join-Path $env:WINDIR 'explorer.exe') -ArgumentList ('/n,"' + $root + '"')
$shell = New-Object -ComObject Shell.Application
$handle = [IntPtr]::Zero
$fixtureShellWindow = $null
$end = [DateTime]::UtcNow.AddSeconds(15)
while ($handle -eq [IntPtr]::Zero -and [DateTime]::UtcNow -lt $end) {
    foreach ($window in @($shell.Windows())) {
        if ($null -eq $window) { continue }
        try {
            $location = [uri]$window.LocationURL
            if ($location.IsFile -and $location.LocalPath.TrimEnd('\') -ieq $root) {
                $handle = [IntPtr][long]$window.HWND
                $fixtureShellWindow = $window
                break
            }
        } catch { continue }
    }
    if ($handle -eq [IntPtr]::Zero) { Start-Sleep -Milliseconds 250 }
}
if ($handle -eq [IntPtr]::Zero) { throw "Explorer did not open the isolated fixture: $root" }
$desktop = [System.Windows.Automation.AutomationElement]::RootElement
$fixture = [System.Windows.Automation.AutomationElement]::FromHandle($handle)
$walker = [System.Windows.Automation.TreeWalker]::ControlViewWalker
$menuType = [System.Windows.Automation.ControlType]::Menu
$itemType = [System.Windows.Automation.ControlType]::MenuItem
$separatorType = [System.Windows.Automation.ControlType]::Separator
$property = [System.Windows.Automation.AutomationElement]::ControlTypeProperty
$menuFilter = New-Object System.Windows.Automation.PropertyCondition -ArgumentList @($property,$menuType)
[uint32]$process = 0
$thread = [ZapMenuCapture]::GetWindowThreadProcessId($handle, [ref]$process)

function In-FixtureForeground {
    $h = [ZapMenuCapture]::GetForegroundWindow()
    for ($i=0; $i -lt 12 -and $h -ne [IntPtr]::Zero; $i++) {
        if ($h -eq $handle) { return $true }
        $h = [ZapMenuCapture]::GetWindow($h, 4) # GW_OWNER
    }
    return $false
}
function Read-Native($menu, [string]$parent, [int]$depth) {
    if ($depth -gt 12 -or $menu -eq [IntPtr]::Zero) { return }
    for ($i=0; $i -lt [ZapMenuCapture]::GetMenuItemCount($menu) -and $i -lt 200; $i++) {
        $position = "$parent/$i"
        $buf = [Text.StringBuilder]::new(1024)
        [void][ZapMenuCapture]::GetMenuString($menu, $i, $buf, $buf.Capacity, 0x400)
        $state = [ZapMenuCapture]::GetMenuState($menu, $i, 0x400)
        $child = [ZapMenuCapture]::GetSubMenu($menu, $i)
        $kind = if ($child -ne [IntPtr]::Zero) { 'Submenu' } elseif ($state -band 0x800) { 'Separator' } else { 'Item' }
        [pscustomobject]@{ Source='HMENU'; Position=$position; Depth=$depth; Kind=$kind; Label=$buf.ToString(); State=$state }
        Read-Native $child $position ($depth+1)
    }
}
function Read-UiBranch($node, [string]$position, [int]$depth) {
    if ($depth -gt 12) { return }
    $type = $node.Current.ControlType
    if (@($menuType,$itemType,$separatorType) -contains $type) {
        [pscustomobject]@{
            Source='UIA'; Position=$position; Depth=$depth
            Kind=$type.ProgrammaticName; Label=$node.Current.Name; State=$node.Current.IsEnabled
        }
    }
    $child = $walker.GetFirstChild($node)
    for ($i=0; $null -ne $child -and $i -lt 200; $i++) {
        Read-UiBranch $child "$position/$i" ($depth+1)
        $child = $walker.GetNextSibling($child)
    }
}
function Read-Frame {
    if (-not (In-FixtureForeground)) { return }
    try { $current = [uri]$fixtureShellWindow.LocationURL } catch { return }
    if (-not $current.IsFile -or $current.LocalPath.TrimEnd('\') -ine $root) { return }
    $menus = [System.Collections.Generic.List[IntPtr]]::new()
    $node = $walker.GetFirstChild($desktop)
    while ($null -ne $node) {
        if ($node.Current.ProcessId -eq $process -and $node.Current.ClassName -eq '#32768') {
            $popup = [IntPtr][long]$node.Current.NativeWindowHandle
            [uint32]$candidatePid=0
            $candidateThread = [ZapMenuCapture]::GetWindowThreadProcessId($popup, [ref]$candidatePid)
            if ($candidateThread -eq $thread -and [ZapMenuCapture]::IsWindowVisible($popup)) {
                $menu = [IntPtr]::Zero
                # MN_GETHMENU: read the opaque HMENU; no selection or command is sent.
                [void][ZapMenuCapture]::SendMessageTimeout($popup, 0x01E1, [UIntPtr]::Zero, [IntPtr]::Zero, 2, 200, [ref]$menu)
                if ($menu -ne [IntPtr]::Zero -and -not $menus.Contains($menu)) { $menus.Add($menu) }
            }
        }
        $node = $walker.GetNextSibling($node)
    }
    $j=0
    if ($menus.Count -gt 0) {
        foreach ($menu in $menus) { Read-Native $menu "hmenu-$j" 0; $j++ }
        return
    }
    $scope = [System.Windows.Automation.TreeScope]::Descendants
    foreach ($menu in $fixture.FindAll($scope,$menuFilter)) {
        if (-not $menu.Current.IsOffscreen) { Read-UiBranch $menu "uia-$j" 0; $j++ }
    }
}

$routes = [ordered]@{
    'file'='Right-click only file-fixture.txt.'
    'folder'='Right-click only folder-fixture.'
    'mixed'='Ctrl-select both entries, then right-click the selection.'
    'background'='Clear selection, then right-click empty space.'
    'shift-file'='Hold Shift and right-click only file-fixture.txt.'
    'shift-folder'='Hold Shift and right-click only folder-fixture.'
    'shift-mixed'='Ctrl-select both entries, then Shift-right-click them.'
    'shift-background'='Clear selection, then Shift-right-click empty space.'
}
$missing=0
$result = [System.Collections.Generic.List[object]]::new()
foreach ($route in $routes.Keys) {
    $surfaces = if ($SkipPrimary -or $route.StartsWith('shift-')) { @('classic') } else { @('primary','classic') }
    foreach ($surface in $surfaces) {
        $stage = "$route/$surface"
        Write-Host "`n$stage : $($routes[$route])"
        if ($surface -eq 'classic') { Write-Host 'Open Show more options if the initial menu is modern. Hover Zap if present, never click a Zap leaf.' }
        [void](Read-Host "Press Enter, switch to the audit folder, open the menu within $CaptureSeconds seconds")
        $until = [DateTime]::UtcNow.AddSeconds($CaptureSeconds)
        $seen=@{}
        while ([DateTime]::UtcNow -lt $until) {
            try {
                $frame = @(Read-Frame)
                if ($frame.Count -gt 0) {
                    $signature = ($frame | ForEach-Object { "$($_.Source)/$($_.Position)/$($_.Kind)/$($_.Label)/$($_.State)" }) -join '|'
                    if (-not $seen.ContainsKey($signature)) {
                        $seen[$signature]=$true
                        foreach ($row in $frame) {
                            $row | Add-Member -NotePropertyName Stage -NotePropertyValue $stage
                            $row | Add-Member -NotePropertyName Frame -NotePropertyValue $seen.Count
                            $result.Add($row)
                        }
                    }
                }
            } catch [System.Windows.Automation.ElementNotAvailableException] {
                # Menu was closed during this snapshot; try again.
            }
            Start-Sleep -Milliseconds 350
        }
        if ($seen.Count -eq 0) { $missing++ }
        "$stage : $($seen.Count) observed frames" | Add-Content -LiteralPath $notes -Encoding UTF8
        if ($result.Count -gt 0) { $result | Export-Csv -LiteralPath $evidence -Encoding UTF8 -NoTypeInformation }
        Write-Host "Captured $($seen.Count) frames. Press Esc in Explorer before returning."
    }
}
Write-Host "Notes: $notes ; CSV if any menus observed: $evidence"
if ($missing -ne 0) { exit 2 }
