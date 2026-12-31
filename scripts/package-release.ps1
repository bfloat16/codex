<#
.SYNOPSIS
    Build and package a self-contained Codex CLI release bundle for Windows
    following CodexPackageLayout (layoutVersion 1).

.DESCRIPTION
    Produces:
      <OutputDir>/codex-<version>-<target>/
        codex-package.json
        bin/codex.exe
        codex-resources/codex-windows-sandbox-setup.exe
        codex-resources/codex-command-runner.exe
        codex-path/rg.exe          (optional, auto-discovered from PATH unless -NoRg)
        LICENSE / NOTICE           (if present at repo root)
      <OutputDir>/codex-<version>-<target>.zip
      <OutputDir>/codex-<version>-<target>.zip.sha256

.EXAMPLE
    .\scripts\package-release.ps1
.EXAMPLE
    .\scripts\package-release.ps1 -SkipBuild -OutputDir dist
#>
[CmdletBinding()]
param(
    [string]$Profile = "release",
    [string]$Target = "",
    [string]$OutputDir = "dist",
    [string]$Version = "",
    [switch]$SkipBuild,
    [string]$RgPath = "",
    [switch]$NoRg,
    [switch]$NoArchive
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

function Get-Sha256Hex {
    param([Parameter(Mandatory = $true)][string]$Path)
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $stream = [System.IO.File]::OpenRead($Path)
        try {
            $bytes = $sha.ComputeHash($stream)
            return ([System.BitConverter]::ToString($bytes) -replace "-", "").ToLowerInvariant()
        } finally {
            $stream.Dispose()
        }
    } finally {
        $sha.Dispose()
    }
}

function Write-Utf8NoBom {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][string]$Content
    )
    $normalized = $Content.Replace("`r`n", "`n")
    [System.IO.File]::WriteAllText($Path, $normalized, (New-Object System.Text.UTF8Encoding($false)))
}

function Normalize-SemverVersion {
    param(
        [Parameter(Mandatory = $true)][string]$Raw,
        [Parameter(Mandatory = $true)][string]$Source
    )
    $trimmed = $Raw.Trim()
    if ($trimmed -match '^v?(\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?)$') {
        return $Matches[1]
    }
    throw "Invalid semver version '$trimmed' from $Source"
}

function Get-ExactSemverGitTag {
    param([Parameter(Mandatory = $true)][string]$RepoRoot)
    $prevPreference = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        $tags = & git -C $RepoRoot tag --points-at HEAD --sort=-v:refname 2>$null
        if ($LASTEXITCODE -ne 0 -or -not $tags) {
            return $null
        }
        foreach ($tag in $tags) {
            $trimmed = ([string]$tag).Trim()
            if ($trimmed -match '^v?(\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?)$') {
                return @{
                    Tag     = $trimmed
                    Version = $Matches[1]
                }
            }
        }
        return $null
    } finally {
        $ErrorActionPreference = $prevPreference
    }
}

function Resolve-ReleaseVersion {
    param(
        [Parameter(Mandatory = $true)][string]$RepoRoot,
        [string]$ExplicitVersion = ""
    )
    if ($ExplicitVersion) {
        return @{
            Version = (Normalize-SemverVersion -Raw $ExplicitVersion -Source "-Version")
            Source  = "-Version"
        }
    }

    $tagInfo = Get-ExactSemverGitTag -RepoRoot $RepoRoot
    if ($tagInfo) {
        return @{
            Version = $tagInfo.Version
            Source  = "git tag $($tagInfo.Tag)"
        }
    }

    $versionFile = Join-Path $RepoRoot "VERSION"
    if (Test-Path -LiteralPath $versionFile -PathType Leaf) {
        $raw = (Get-Content -LiteralPath $versionFile -Raw).Trim()
        return @{
            Version = (Normalize-SemverVersion -Raw $raw -Source $versionFile)
            Source  = "VERSION"
        }
    }

    throw "Could not determine release version (pass -Version, tag HEAD with vX.Y.Z, or create $versionFile)"
}

function Get-WorkspaceVersion {
    param([Parameter(Mandatory = $true)][string]$CargoTomlPath)
    $inWorkspacePackage = $false
    foreach ($line in Get-Content -LiteralPath $CargoTomlPath) {
        $trimmed = $line.Trim()
        if ($trimmed -match '^\[(.+)\]$') {
            $inWorkspacePackage = ($Matches[1] -eq 'workspace.package')
            continue
        }
        if ($inWorkspacePackage -and $trimmed -match '^version\s*=\s*"([^"]+)"') {
            return $Matches[1]
        }
    }
    throw "Could not find [workspace.package] version in $CargoTomlPath"
}

function Get-HostTargetTriple {
    $output = & rustc -vV
    if ($LASTEXITCODE -ne 0) {
        throw "rustc -vV failed with exit code $LASTEXITCODE"
    }
    foreach ($line in $output) {
        if ($line -match '^host:\s*(\S+)$') {
            return $Matches[1]
        }
    }
    throw "Could not determine host target triple from rustc -vV"
}

function Resolve-CargoBinDir {
    param(
        [Parameter(Mandatory = $true)][string]$RepoRoot,
        [Parameter(Mandatory = $true)][string]$BuildProfile,
        [string]$BuildTarget
    )
    $targetRoot = if ($env:CARGO_TARGET_DIR) {
        $env:CARGO_TARGET_DIR
    } else {
        Join-Path $RepoRoot "target"
    }
    $profileDir = if ($BuildProfile -eq "dev") { "debug" } else { $BuildProfile }
    if ($BuildTarget) {
        return Join-Path (Join-Path $targetRoot $BuildTarget) $profileDir
    }
    return Join-Path $targetRoot $profileDir
}

function Resolve-RipgrepPath {
    param(
        [string]$ExplicitPath,
        [switch]$DisableRg,
        [bool]$AllowHostAutoDetect = $true
    )
    if ($DisableRg) {
        return $null
    }
    if ($ExplicitPath) {
        if (-not (Test-Path -LiteralPath $ExplicitPath -PathType Leaf)) {
            throw "Specified -RgPath does not exist: $ExplicitPath"
        }
        $candidate = Get-Item -LiteralPath $ExplicitPath
    } elseif ($AllowHostAutoDetect) {
        $cmd = Get-Command rg.exe -CommandType Application -ErrorAction SilentlyContinue |
            Select-Object -First 1
        if (-not $cmd) {
            return $null
        }
        $candidate = Get-Item -LiteralPath $cmd.Source
    } else {
        return $null
    }

    # A shim can pass --version on the build machine and still break after extraction.
    $shimFile = [System.IO.Path]::ChangeExtension($candidate.FullName, ".shim")
    if ($candidate.VersionInfo.FileDescription -match 'ShimGen|Chocolatey Shim') {
        $tools = Join-Path $candidate.Directory.Parent.FullName "lib\ripgrep\tools"
        $binaries = @(Get-ChildItem -LiteralPath $tools -Filter rg.exe -Recurse -File -ErrorAction SilentlyContinue)
        if ($binaries.Count -ne 1) {
            throw "Cannot resolve Chocolatey shim '$($candidate.FullName)' to a unique rg.exe. Pass -RgPath with the real executable."
        }
        $candidate = $binaries[0]
    } elseif (Test-Path -LiteralPath $shimFile -PathType Leaf) {
        # Scoop keeps the target in a sidecar next to the launcher.
        $shim = Get-Content -LiteralPath $shimFile -Raw
        if ($shim -notmatch '(?m)^\s*path\s*=\s*"([^"]+)"\s*$' -or
            -not (Test-Path -LiteralPath $Matches[1] -PathType Leaf)) {
            throw "Cannot resolve '$shimFile'. Pass -RgPath with the real executable."
        }
        $candidate = Get-Item -LiteralPath $Matches[1]
    }

    if ($candidate.VersionInfo.FileDescription -match 'ShimGen|Chocolatey Shim' -or
        (Test-Path -LiteralPath ([System.IO.Path]::ChangeExtension($candidate.FullName, ".shim")) -PathType Leaf)) {
        throw "Refusing to package a ripgrep shim: $($candidate.FullName)"
    }
    return $candidate.FullName
}

$repoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot "..")).Path
$cargoToml = Join-Path $repoRoot "Cargo.toml"
$resolvedVersion = Resolve-ReleaseVersion -RepoRoot $repoRoot -ExplicitVersion $Version
$version = $resolvedVersion.Version
$versionSource = $resolvedVersion.Source
$codexVersion = Get-WorkspaceVersion -CargoTomlPath $cargoToml
$hostTriple = Get-HostTargetTriple
$effectiveTarget = if ($Target) { $Target } else { $hostTriple }
$resolvedRg = Resolve-RipgrepPath -ExplicitPath $RgPath -DisableRg:$NoRg -AllowHostAutoDetect:($effectiveTarget -eq $hostTriple)

Write-Host "[package-release] version=$version ($versionSource) codexVersion=$codexVersion target=$effectiveTarget profile=$Profile"

if (-not $SkipBuild) {
    $cargoArgs = @(
        "build",
        "--profile", $Profile,
        "-p", "codex-cli", "--bin", "codex",
        "-p", "codex-windows-sandbox",
        "--bin", "codex-windows-sandbox-setup",
        "--bin", "codex-command-runner"
    )
    if ($Target) {
        $cargoArgs += @("--target", $Target)
    }

    Write-Host ("[package-release] running: cargo " + ($cargoArgs -join " "))
    $prevAppVersion = $env:CODEX_APP_VERSION
    $env:CODEX_APP_VERSION = $version
    Push-Location -LiteralPath $repoRoot
    try {
        & cargo @cargoArgs
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build failed with exit code $LASTEXITCODE"
        }
    } finally {
        Pop-Location
        if ($null -eq $prevAppVersion) {
            Remove-Item Env:CODEX_APP_VERSION -ErrorAction SilentlyContinue
        } else {
            $env:CODEX_APP_VERSION = $prevAppVersion
        }
    }
}

$cargoBinDir = Resolve-CargoBinDir -RepoRoot $repoRoot -BuildProfile $Profile -BuildTarget $Target
$codexExe = Join-Path $cargoBinDir "codex.exe"
$setupExe = Join-Path $cargoBinDir "codex-windows-sandbox-setup.exe"
$runnerExe = Join-Path $cargoBinDir "codex-command-runner.exe"

foreach ($required in @($codexExe, $setupExe, $runnerExe)) {
    if (-not (Test-Path -LiteralPath $required -PathType Leaf)) {
        throw "Required binary not found: $required (run without -SkipBuild or check -Profile/-Target)"
    }
}

$resolvedOutputRoot = if ([System.IO.Path]::IsPathRooted($OutputDir)) {
    $OutputDir
} else {
    Join-Path $repoRoot $OutputDir
}
$packageName = "codex-$version-$effectiveTarget"
$stageDir = Join-Path $resolvedOutputRoot $packageName
$binDir = Join-Path $stageDir "bin"
$resourcesDir = Join-Path $stageDir "codex-resources"
$pathDir = Join-Path $stageDir "codex-path"

if (Test-Path -LiteralPath $stageDir) {
    Remove-Item -LiteralPath $stageDir -Recurse -Force
}
New-Item -ItemType Directory -Path $binDir -Force | Out-Null
New-Item -ItemType Directory -Path $resourcesDir -Force | Out-Null

Copy-Item -LiteralPath $codexExe -Destination (Join-Path $binDir "codex.exe")
Copy-Item -LiteralPath $setupExe -Destination (Join-Path $resourcesDir "codex-windows-sandbox-setup.exe")
Copy-Item -LiteralPath $runnerExe -Destination (Join-Path $resourcesDir "codex-command-runner.exe")

$hasPathDir = $false
if ($resolvedRg) {
    New-Item -ItemType Directory -Path $pathDir -Force | Out-Null
    Copy-Item -LiteralPath $resolvedRg -Destination (Join-Path $pathDir "rg.exe")
    $hasPathDir = $true
    Write-Host "[package-release] bundled ripgrep: $resolvedRg -> codex-path/rg.exe"
} elseif (-not $NoRg) {
    Write-Warning "rg.exe not found on PATH; codex-path/rg.exe was not bundled (pass -RgPath to include it)."
}

foreach ($doc in @("LICENSE", "NOTICE")) {
    $docSrc = Join-Path $repoRoot $doc
    if (Test-Path -LiteralPath $docSrc -PathType Leaf) {
        Copy-Item -LiteralPath $docSrc -Destination (Join-Path $stageDir $doc)
    }
}

$modelsJsonSrc = Join-Path $repoRoot "crates\models-manager\models.json"
if (Test-Path -LiteralPath $modelsJsonSrc -PathType Leaf) {
    Copy-Item -LiteralPath $modelsJsonSrc -Destination (Join-Path $stageDir "models.json")
    Write-Host "[package-release] included default catalog: models.json (auto-loaded; override via CODEX_HOME/models.json)"
}

$manifestObj = [ordered]@{
    layoutVersion = 1
    version       = $version
    codexVersion  = $codexVersion
    target        = $effectiveTarget
    variant       = "codex"
    entrypoint    = "bin/codex.exe"
    resourcesDir  = "codex-resources"
}
if ($hasPathDir) {
    $manifestObj["pathDir"] = "codex-path"
}
$manifestJson = ($manifestObj | ConvertTo-Json -Depth 4) + "`n"
Write-Utf8NoBom -Path (Join-Path $stageDir "codex-package.json") -Content $manifestJson

if ($effectiveTarget -eq $hostTriple) {
    if ($hasPathDir) {
        $stagedRg = Join-Path $pathDir "rg.exe"
        $rgVersion = @(& $stagedRg --version)
        if ($LASTEXITCODE -ne 0 -or $rgVersion.Count -eq 0 -or $rgVersion[0] -notmatch '^ripgrep \d+\.') {
            throw "Staged ripgrep failed smoke check: $stagedRg --version"
        }
        Write-Host "[package-release] smoke check passed: $($rgVersion[0])"
    }
    $stagedCodex = Join-Path $binDir "codex.exe"
    $verOut = & $stagedCodex --version
    if ($LASTEXITCODE -ne 0) {
        throw "Staged binary failed smoke check: $stagedCodex --version"
    }
    Write-Host "[package-release] smoke check passed: $verOut"
    if ($verOut -notmatch [regex]::Escape($version)) {
        Write-Warning "Staged binary version '$verOut' does not contain package version '$version'."
    }
}

Write-Host ""
Write-Host "[package-release] staged layout: $stageDir"
Get-ChildItem -LiteralPath $stageDir -Recurse -File | Sort-Object FullName | ForEach-Object {
    $rel = $_.FullName.Substring($stageDir.Length + 1).Replace("\", "/")
    $mb = $_.Length / 1MB
    Write-Host ("  {0,-50} {1,8:N2} MB" -f $rel, $mb)
}

if (-not $NoArchive) {
    $zipPath = Join-Path $resolvedOutputRoot "$packageName.zip"
    $shaPath = "$zipPath.sha256"
    if (Test-Path -LiteralPath $zipPath) {
        Remove-Item -LiteralPath $zipPath -Force
    }
    Compress-Archive -Path $stageDir -DestinationPath $zipPath -CompressionLevel Optimal
    $hash = Get-Sha256Hex -Path $zipPath
    Write-Utf8NoBom -Path $shaPath -Content "$hash  $packageName.zip`n"
    $zipMb = (Get-Item -LiteralPath $zipPath).Length / 1MB
    Write-Host ""
    Write-Host ("[package-release] archive: {0} ({1:N2} MB)" -f $zipPath, $zipMb)
    Write-Host "[package-release] sha256:  $hash"
}
