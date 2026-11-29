param(
    [string]$Version = "5.7.0",
    [string]$Changelog = "v5.7.0: Instalador unico todo-en-uno (.exe), AuraBeats DAW + ArtCraft Suite en Aura Studio, desinstalacion limpia sin rastros desde Restaurar Windows (Explorer y Ctrl+Shift+Esc intactos) y optimizacion profunda de CPU/GPU/RAM."
)

$ErrorActionPreference = "Stop"
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
if (-not $env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = "4" }

$scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$root = Split-Path -Parent $scriptDir
$appDir = Join-Path $root "app"
$buildDir = Join-Path $root "build"
New-Item -ItemType Directory -Force -Path $appDir | Out-Null
New-Item -ItemType Directory -Force -Path $buildDir | Out-Null

# Auto-detect MSVC (CI / Visual Studio) vs GNU + WinLibs toolchain
$cargoArgsPrefix = @()
$hasMsvc = $null -ne (Get-Command cl.exe -ErrorAction SilentlyContinue)
if (-not $hasMsvc) {
    $vsWhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    if (Test-Path $vsWhere) {
        $vsInst = & $vsWhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath 2>$null
        if ($vsInst) { $hasMsvc = $true }
    }
}
if (-not $hasMsvc) {
    $winlibsBin = "D:\AuraBeats\.winlibs\mingw64\bin"
    if (Test-Path $winlibsBin) { $env:PATH = "$winlibsBin;$env:PATH" }
    $cargoArgsPrefix = @("+stable-x86_64-pc-windows-gnu")
}

Write-Host "Compilando AuraOS Suite v$Version (11 binarios 100% Rust + paquete integrado en AuraShell-Setup.exe)..." -ForegroundColor Cyan
Set-Location $root
$buildArgs = $cargoArgsPrefix + @(
    "build", "--release",
    "--bin", "AuraShell", "--bin", "AuraWallpaper", "--bin", "AuraFiles", "--bin", "AuraPhotos",
    "--bin", "AuraPlayer", "--bin", "AuraNotes", "--bin", "AuraLock", "--bin", "AuraSettings",
    "--bin", "AuraTasks", "--bin", "AuraPDF", "--bin", "AuraShot"
)
& cargo @buildArgs
if ($LASTEXITCODE -ne 0) { Write-Error "Falló cargo build --release" }

$bins = @(
    "AuraShell.exe", "AuraWallpaper.exe", "AuraFiles.exe", "AuraPhotos.exe", "AuraPlayer.exe",
    "AuraNotes.exe", "AuraLock.exe", "AuraSettings.exe", "AuraTasks.exe",
    "AuraPDF.exe", "AuraShot.exe"
)
foreach ($b in $bins) {
    Copy-Item (Join-Path $root "target\release\$b") (Join-Path $appDir $b) -Force
}

# Copy ALL `.ico` and `*_256.png` companion icons from assets/icons into app/
$iconsDir = Join-Path $root "assets\icons"
if (Test-Path $iconsDir) {
    Get-ChildItem $iconsDir -File | Where-Object { $_.Extension -in ".ico", ".png" } | ForEach-Object {
        Copy-Item $_.FullName (Join-Path $appDir $_.Name) -Force
    }
}

foreach ($asset in @("restore-windows.ps1", "APBOptimizer.ps1")) {
    $src = Join-Path $scriptDir $asset
    if (Test-Path $src) {
        Copy-Item $src (Join-Path $appDir $asset) -Force
    }
}

$now = Get-Date
$meta = [ordered]@{
    Version     = $Version
    BuildNumber = [long]$now.ToString("yyyyMMddHHmmss")
    BuildTime   = $now.ToString("yyyy-MM-dd HH:mm")
    SourceDir   = $appDir
    Changelog   = $Changelog
}
[System.IO.File]::WriteAllText((Join-Path $appDir "version.json"), ($meta | ConvertTo-Json -Depth 3), (New-Object System.Text.UTF8Encoding($false)))

# Package app/ into self-extracting payload zip so AuraShell-Setup.exe works 100% standalone
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem
$osPayloadZip = Join-Path $buildDir "AuraOS-Payload.zip"
if (Test-Path $osPayloadZip) { Remove-Item $osPayloadZip -Force }
[System.IO.Compression.ZipFile]::CreateFromDirectory($appDir, $osPayloadZip, [System.IO.Compression.CompressionLevel]::Optimal, $false)

# Clean any stray binaries/manifests previously left in repo root (only AuraShell-Setup.exe sits outside folders)
Get-ChildItem $root -File | Where-Object {
    ($_.Extension -in ".exe", ".old", ".pdb", ".log" -and $_.Name -ne "AuraShell-Setup.exe") -or $_.Name -eq "version.json"
} | Remove-Item -Force -ErrorAction SilentlyContinue

# Build AuraShell-Setup.exe cleanly in root with embedded AuraOS.Payload.zip (+ AuraBeats.Payload.zip when available)
$instSrc = Join-Path $root "installer\Installer.cs"
$outSetup = Join-Path $root "AuraShell-Setup.exe"
$shellIco = Join-Path $iconsDir "AuraShell.ico"
$fxDir = "C:\Windows\Microsoft.NET\Framework64\v4.0.30319"
$csc = Join-Path $fxDir "csc.exe"
$wpfDir = Join-Path $fxDir "WPF"
if ((Test-Path $instSrc) -and (Test-Path $csc)) {
    Write-Host "Compilando AuraShell-Setup.exe todo-en-uno v$Version..." -ForegroundColor Cyan
    $refs = @(
        "/r:$wpfDir\PresentationCore.dll",
        "/r:$wpfDir\PresentationFramework.dll",
        "/r:$wpfDir\WindowsBase.dll",
        "/r:$fxDir\System.Xaml.dll",
        "/r:$fxDir\System.Drawing.dll",
        "/r:$fxDir\System.Windows.Forms.dll",
        "/r:$fxDir\System.Web.Extensions.dll",
        "/r:$fxDir\System.IO.Compression.dll",
        "/r:$fxDir\System.IO.Compression.FileSystem.dll",
        "/r:$fxDir\Microsoft.CSharp.dll",
        "/resource:$osPayloadZip,AuraOS.Payload.zip"
    )
    $abPayloadZip = Join-Path $buildDir "AuraBeats-Payload.zip"
    if ((Test-Path $abPayloadZip) -and ((Get-Item $abPayloadZip).Length -le 52428800)) {
        $refs += "/resource:$abPayloadZip,AuraBeats.Payload.zip"
        Write-Host ("  + Embebiendo AuraBeats.Payload.zip ({0} MB)" -f [math]::Round((Get-Item $abPayloadZip).Length / 1MB, 2)) -ForegroundColor DarkCyan
    }
    $argsSetup = @("/target:winexe", "/optimize+", "/nologo", "/utf8output", "/out:$outSetup", "/win32icon:$shellIco") + $refs + @($instSrc)
    & $csc @argsSetup
    if ($LASTEXITCODE -ne 0) { Write-Error "Falló la compilación de AuraShell-Setup.exe" }
}

$summary = ($bins | ForEach-Object { "{0} ({1} KB)" -f $_, [math]::Round((Get-Item (Join-Path $appDir $_)).Length / 1KB, 1) }) + @(
    "AuraShell-Setup.exe ({0} MB)" -f [math]::Round((Get-Item $outSetup).Length / 1MB, 2)
)
Write-Host ("Compilación v{0} lista (root limpio -> solo AuraShell-Setup.exe todo-en-uno + app\): {1}" -f $Version, ($summary -join " | ")) -ForegroundColor Green
