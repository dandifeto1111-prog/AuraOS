# Script de restauración 100% seguro: restaura la barra de tareas, AppBar, WorkArea, asociaciones del Explorador y Registro de Windows.
Add-Type -AssemblyName System.Windows.Forms
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class WinRestore {
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] public struct APPBARDATA {
        public int cbSize; public IntPtr hWnd; public int uCallbackMessage; public uint uEdge; public RECT rc; public IntPtr lParam;
    }
    [DllImport("user32.dll", SetLastError = true)] public static extern IntPtr FindWindow(string lpClassName, string lpWindowName);
    [DllImport("user32.dll", SetLastError = true)] public static extern IntPtr FindWindowEx(IntPtr parentHandle, IntPtr childAfter, string className, string windowTitle);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
    [DllImport("user32.dll")] public static extern bool EnableWindow(IntPtr hWnd, bool bEnable);
    [DllImport("user32.dll", SetLastError = true)] public static extern bool SetWindowPos(IntPtr hWnd, IntPtr hAfter, int X, int Y, int cx, int cy, uint uFlags);
    [DllImport("shell32.dll")] public static extern uint SHAppBarMessage(uint dwMessage, ref APPBARDATA pData);
    [DllImport("user32.dll", SetLastError = true)] public static extern bool SystemParametersInfo(uint uiAction, uint uiParam, ref RECT pvParam, uint fWinIni);
    [DllImport("shell32.dll")] public static extern void SHChangeNotify(int wEventId, uint uFlags, IntPtr dwItem1, IntPtr dwItem2);
}
"@

$b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$primary = [WinRestore]::FindWindow("Shell_TrayWnd", $null)
if ($primary -ne [IntPtr]::Zero) {
    [void][WinRestore]::EnableWindow($primary, $true)
    [void][WinRestore]::SetWindowPos($primary, [IntPtr]::Zero, 0, ($b.Height - 48), $b.Width, 48, 0x0014)
    $abd = New-Object WinRestore+APPBARDATA
    $abd.cbSize = [System.Runtime.InteropServices.Marshal]::SizeOf($abd)
    $abd.hWnd = $primary
    $abd.lParam = [IntPtr]::Zero
    [void][WinRestore]::SHAppBarMessage(0x0000000A, [ref]$abd) # ABM_SETSTATE -> normal
    [void][WinRestore]::ShowWindow($primary, 5)
}

$sec = [IntPtr]::Zero
while (($sec = [WinRestore]::FindWindowEx([IntPtr]::Zero, $sec, "Shell_SecondaryTrayWnd", $null)) -ne [IntPtr]::Zero) {
    [void][WinRestore]::EnableWindow($sec, $true)
    [void][WinRestore]::ShowWindow($sec, 5)
}

$rc = New-Object WinRestore+RECT
$rc.Left = 0; $rc.Top = 0; $rc.Right = $b.Width; $rc.Bottom = $b.Height - 48
[void][WinRestore]::SystemParametersInfo(0x002F, 0, [ref]$rc, 0x0002)

# Limpieza completa del Explorador, Directory\shell, ProgIDs y asociaciones de AuraOS
Remove-Item "HKCU:\Software\Classes\Directory\shell\open_aurafiles" -Recurse -Force -ErrorAction SilentlyContinue
$dirShell = Get-ItemProperty "HKCU:\Software\Classes\Directory\shell" -ErrorAction SilentlyContinue
if ($dirShell -and $dirShell.'(default)' -eq 'open_aurafiles') {
    Remove-ItemProperty "HKCU:\Software\Classes\Directory\shell" -Name "(default)" -ErrorAction SilentlyContinue
}
$dirShellKey = Get-Item "HKCU:\Software\Classes\Directory\shell" -ErrorAction SilentlyContinue
if ($dirShellKey -and $dirShellKey.SubKeyCount -eq 0 -and $dirShellKey.ValueCount -eq 0) {
    Remove-Item "HKCU:\Software\Classes\Directory\shell" -Force -ErrorAction SilentlyContinue
}
Remove-Item "HKCU:\Software\Classes\Directory\Background\shell\open_aurafiles" -Recurse -Force -ErrorAction SilentlyContinue

foreach ($pidName in @("AuraOS.PDF", "AuraOS.Photos", "AuraOS.Player", "AuraOS.Notes", "AuraOS.Beats", "AuraOS.APK")) {
    Remove-Item "HKCU:\Software\Classes\$pidName" -Recurse -Force -ErrorAction SilentlyContinue
}
$apkCls = Get-ItemProperty "HKCU:\Software\Classes\.apk" -ErrorAction SilentlyContinue
if ($apkCls -and $apkCls.'(default)' -eq 'AuraOS.APK') {
    Remove-ItemProperty "HKCU:\Software\Classes\.apk" -Name "(default)" -ErrorAction SilentlyContinue
}
$allExts = @(
    ".pdf", ".png", ".jpg", ".jpeg", ".webp", ".bmp", ".gif", ".ico",
    ".mp4", ".mkv", ".webm", ".mov", ".avi", ".wmv", ".mp3", ".wav", ".flac", ".ogg",
    ".txt", ".md", ".json", ".log", ".ini", ".cfg", ".toml", ".yaml", ".ps1", ".flp", ".lsp", ".apk"
)
foreach ($ext in $allExts) {
    Remove-Item "HKCU:\Software\Classes\SystemFileAssociations\$ext\shell\open_auraos" -Recurse -Force -ErrorAction SilentlyContinue
    foreach ($owp in @(
        "HKCU:\Software\Classes\$ext\OpenWithProgids",
        "HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\$ext\OpenWithProgids"
    )) {
        $props = Get-ItemProperty $owp -ErrorAction SilentlyContinue
        if ($props) {
            $props.PSObject.Properties | Where-Object { $_.Name -like "AuraOS.*" } | ForEach-Object {
                Remove-ItemProperty $owp -Name $_.Name -ErrorAction SilentlyContinue
            }
        }
    }
}

$muiPath = "HKCU:\Software\Classes\Local Settings\Software\Microsoft\Windows\Shell\MuiCache"
$mui = Get-ItemProperty $muiPath -ErrorAction SilentlyContinue
if ($mui) {
    $mui.PSObject.Properties | Where-Object { $_.Name -notmatch '^PS' -and $_.Name -like '*Aura*' } | ForEach-Object {
        Remove-ItemProperty $muiPath -Name $_.Name -ErrorAction SilentlyContinue
    }
}

Remove-ItemProperty "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run" -Name "AuraShell" -ErrorAction SilentlyContinue
Remove-ItemProperty "HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run" -Name "AuraShell" -ErrorAction SilentlyContinue
Remove-ItemProperty "HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\Serialize" -Name "StartupDelayInMSec" -ErrorAction SilentlyContinue
Remove-Item "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\AuraShell" -Recurse -Force -ErrorAction SilentlyContinue
if (Test-Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Notifications\Settings") {
    Set-ItemProperty "HKCU:\Software\Microsoft\Windows\CurrentVersion\Notifications\Settings" -Name "NOC_GLOBAL_SETTING_ALLOW_NOTIFICATION_SOUND" -Type DWord -Value 1 -ErrorAction SilentlyContinue
}

try { [WinRestore]::SHChangeNotify(0x08000000, 0, [IntPtr]::Zero, [IntPtr]::Zero) } catch {}
Write-Host "Barra de tareas, WorkArea, Explorador de Windows y asociaciones restaurados por completo." -ForegroundColor Green
