<#
.SYNOPSIS
    AuraSpotify Auto-Updater (Path A: Local Source Rebase + Patch + Build).
    Monitors upstream crmne/spotifast releases, rebases AuraOS customizations,
    re-applies the vendored librespot AI DJ patch, rebuilds without milkdrop,
    and atomically swaps AuraSpotify.exe.
#>
param(
    [switch]$CheckOnly,
    [switch]$Force,
    [string]$TargetTag = "",
    [string]$SourceDir = "d:\AuraSpotifast",
    [string]$DeployDir = "$env:LOCALAPPDATA\AuraShell",
    [string]$AppBundleDir = "d:\AURAOS\app"
)

$ErrorActionPreference = "Stop"

New-Item -ItemType Directory -Force -Path $DeployDir | Out-Null
$StatusPath = Join-Path $DeployDir "auraspotify_update_status.json"
$VersionPath = Join-Path $DeployDir "auraspotify_version.txt"
$LockPath = Join-Path $DeployDir "auraspotify_update.lock"

function Write-UpdateStatus {
    param(
        [string]$State,
        [string]$CurrentVersion,
        [string]$LatestTag,
        [string]$Message
    )
    $obj = [ordered]@{
        state           = $State
        current_version = $CurrentVersion
        latest_tag      = $LatestTag
        message         = $Message
        updated_utc     = (Get-Date).ToUniversalTime().ToString("o")
    }
    $json = $obj | ConvertTo-Json -Depth 4
    $tmp = "$StatusPath.tmp"
    [System.IO.File]::WriteAllText($tmp, $json, (New-Object System.Text.UTF8Encoding $false))
    Move-Item -Force $tmp $StatusPath
}

function Compare-SemVer {
    param([string]$LocalVer, [string]$RemoteTag)
    $aStr = $LocalVer.Trim().TrimStart('v', 'V').Split('-')[0]
    $bStr = $RemoteTag.Trim().TrimStart('v', 'V').Split('-')[0]
    $aParts = @($aStr.Split('.') | ForEach-Object { [int]$_ })
    $bParts = @($bStr.Split('.') | ForEach-Object { [int]$_ })
    for ($i = 0; $i -lt 3; $i++) {
        $av = if ($i -lt $aParts.Count) { $aParts[$i] } else { 0 }
        $bv = if ($i -lt $bParts.Count) { $bParts[$i] } else { 0 }
        if ($bv -gt $av) { return 1 }
        if ($bv -lt $av) { return -1 }
    }
    return 0
}

function Get-LocalCargoVersion {
    param([string]$CargoTomlPath)
    if (Test-Path $CargoTomlPath) {
        $raw = Get-Content $CargoTomlPath -Raw
        if ($raw -match '(?m)^version\s*=\s*"([^"]+)"') {
            return $Matches[1]
        }
    }
    if (Test-Path $VersionPath) {
        return (Get-Content $VersionPath -Raw).Trim()
    }
    return "0.0.0"
}

if (Test-Path $LockPath) {
    $age = (Get-Date).ToUniversalTime() - (Get-Item $LockPath).CreationTimeUtc
    if ($age.TotalMinutes -lt 45) {
        Write-Host "Another AuraSpotify update is already running (lock age: $([int]$age.TotalMinutes)m)."
        exit 0
    }
    Remove-Item -Force $LockPath -ErrorAction SilentlyContinue
}

Set-Content -Path $LockPath -Value $PID -Encoding Ascii

$CurrentVersion = Get-LocalCargoVersion -CargoTomlPath (Join-Path $SourceDir "Cargo.toml")
$LatestTag = $TargetTag

try {
    try {
        [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    } catch {}

    if ([string]::IsNullOrWhiteSpace($LatestTag)) {
        $headers = @{ "User-Agent" = "AuraSpotify-AutoUpdater/1.0" }
        $release = Invoke-RestMethod -Uri "https://api.github.com/repos/crmne/spotifast/releases/latest" -Headers $headers -TimeoutSec 20
        $LatestTag = "$($release.tag_name)".Trim()
    }
    if ([string]::IsNullOrWhiteSpace($LatestTag)) {
        throw "Empty release tag returned from upstream GitHub API."
    }

    $cmp = Compare-SemVer -LocalVer $CurrentVersion -RemoteTag $LatestTag
    if ($cmp -le 0 -and -not $Force) {
        Write-UpdateStatus -State "up_to_date" -CurrentVersion $CurrentVersion -LatestTag $LatestTag -Message "AuraSpotify $CurrentVersion ya esta actualizado."
        Write-Host "Up to date ($CurrentVersion vs $LatestTag)."
        exit 0
    }

    if ($CheckOnly) {
        Write-UpdateStatus -State "update_available" -CurrentVersion $CurrentVersion -LatestTag $LatestTag -Message "Nueva version upstream disponible: $LatestTag (actual: $CurrentVersion)."
        Write-Host "Update available: $LatestTag (current: $CurrentVersion)."
        exit 0
    }

    if (-not (Test-Path (Join-Path $SourceDir ".git"))) {
        throw "Source repository not found at $SourceDir"
    }

    Write-UpdateStatus -State "updating" -CurrentVersion $CurrentVersion -LatestTag $LatestTag -Message "Rebasando AuraSpotify sobre Spotifast $LatestTag..."

    Push-Location $SourceDir
    $origHead = (git rev-parse HEAD).Trim()
    $origBranch = (git rev-parse --abbrev-ref HEAD).Trim()
    if ([string]::IsNullOrWhiteSpace($origBranch) -or $origBranch -eq "HEAD") {
        $origBranch = "aura-main"
    }

    try {
        git fetch origin --tags
        if ($LASTEXITCODE -ne 0) { throw "git fetch origin --tags failed." }

        $dirty = git status --porcelain
        $stashed = $false
        if (-not [string]::IsNullOrWhiteSpace($dirty)) {
            git -c user.name="AuraOS" -c user.email="auraos@local" stash push -u -m "auraspotify-autoupdate"
            if ($LASTEXITCODE -ne 0) { throw "git stash failed." }
            $stashed = $true
        }

        git -c user.name="AuraOS" -c user.email="auraos@local" rebase $LatestTag
        if ($LASTEXITCODE -ne 0) {
            git rebase --abort | Out-Null
            git checkout -B $origBranch $origHead | Out-Null
            if ($stashed) { git stash pop | Out-Null }
            throw "Merge conflict rebasing $origBranch onto $LatestTag. Rolled back cleanly to $origHead."
        }
        if ($stashed) {
            git stash pop
            if ($LASTEXITCODE -ne 0) {
                Write-Warning "Stash pop reported conflicts; keeping rebased tree intact."
            }
        }

        # Sync vendored librespot revision to match the upstream tag's Cargo.toml
        $upstreamCargo = (git show "${LatestTag}:Cargo.toml") -join "`n"
        $librespotRev = $null
        if ($upstreamCargo -match 'librespot-core\s*=\s*\{\s*git\s*=\s*"https://github\.com/crmne/librespot"\s*,\s*rev\s*=\s*"([0-9a-fA-F]+)"') {
            $librespotRev = $Matches[1]
        }

        $vendorDir = Join-Path $SourceDir "vendor\librespot"
        $patchFile = Join-Path $SourceDir "patches\librespot-dj.patch"
        if ($librespotRev -and (Test-Path (Join-Path $vendorDir ".git")) -and (Test-Path $patchFile)) {
            Push-Location $vendorDir
            try {
                git fetch origin
                if ($LASTEXITCODE -ne 0) { throw "librespot git fetch failed." }
                git checkout -B aura-dj $librespotRev
                if ($LASTEXITCODE -ne 0) { throw "librespot checkout $librespotRev failed." }
                git apply --3way $patchFile
                if ($LASTEXITCODE -ne 0) {
                    git reset --hard $librespotRev | Out-Null
                    throw "Failed to apply patches/librespot-dj.patch onto $librespotRev."
                }
            } finally {
                Pop-Location
            }
        }

        Write-UpdateStatus -State "building" -CurrentVersion $CurrentVersion -LatestTag $LatestTag -Message "Compilando AuraSpotify $LatestTag..."
        cargo build --release --no-default-features --features soloist-native-audio --bin spotifast
        if ($LASTEXITCODE -ne 0) {
            git checkout -B $origBranch $origHead | Out-Null
            throw "cargo build failed for $LatestTag; rolled back branch to $origHead."
        }
    } finally {
        Pop-Location
    }

    $builtExe = Join-Path $SourceDir "target\release\spotifast.exe"
    if (-not (Test-Path $builtExe)) {
        throw "Built binary missing at $builtExe"
    }

    function Deploy-Binary {
        param([string]$Src, [string]$Dest)
        $destDir = Split-Path -Parent $Dest
        New-Item -ItemType Directory -Force -Path $destDir | Out-Null
        $newPath = "$Dest.new"
        $oldPath = "$Dest.old"
        Copy-Item -Force $Src $newPath
        if (Test-Path $oldPath) {
            Remove-Item -Force $oldPath -ErrorAction SilentlyContinue
        }
        if (Test-Path $Dest) {
            try {
                Move-Item -Force $Dest $oldPath
            } catch {
                Remove-Item -Force $Dest -ErrorAction Stop
            }
        }
        Move-Item -Force $newPath $Dest
    }

    Deploy-Binary -Src $builtExe -Dest (Join-Path $DeployDir "AuraSpotify.exe")
    if (Test-Path $AppBundleDir) {
        Deploy-Binary -Src $builtExe -Dest (Join-Path $AppBundleDir "AuraSpotify.exe")
    }

    $NewVersion = Get-LocalCargoVersion -CargoTomlPath (Join-Path $SourceDir "Cargo.toml")
    [System.IO.File]::WriteAllText($VersionPath, $NewVersion, (New-Object System.Text.UTF8Encoding $false))
    Write-UpdateStatus -State "restart_required" -CurrentVersion $NewVersion -LatestTag $LatestTag -Message "AuraSpotify actualizado a $NewVersion ($LatestTag). Reinicia AuraSpotify para aplicar."
    Write-Host "Successfully updated AuraSpotify to $NewVersion ($LatestTag)."
    exit 0
} catch {
    $errMsg = $_.Exception.Message
    Write-UpdateStatus -State "error" -CurrentVersion $CurrentVersion -LatestTag $LatestTag -Message $errMsg
    Write-Error $errMsg
    exit 1
} finally {
    Remove-Item -Force $LockPath -ErrorAction SilentlyContinue
}
