<#
.SYNOPSIS
    Builds release binaries and compiles the ICTDiskless Inno Setup installer.
.PARAMETER SkipBuild
    Skip `cargo build --release` and package existing binaries in target\release.
#>
[CmdletBinding()]
param(
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
Push-Location $repoRoot
try {
    if ($env:USERPROFILE -and (Test-Path (Join-Path $env:USERPROFILE '.cargo\bin'))) {
        $env:PATH = (Join-Path $env:USERPROFILE '.cargo\bin') + ';' + $env:PATH
    }

    $requiredIpxe = @('undionly.kpxe', 'snponly.efi', 'ipxe.efi', 'SOURCE.txt')
    $missingIpxe = $requiredIpxe | Where-Object { -not (Test-Path (Join-Path $repoRoot "assets\ipxe\$_")) }
    if ($missingIpxe) {
        Write-Warning ("Missing assets\ipxe files: {0}. Run 'bash tools/ipxe/build.sh' in WSL to rebuild them." -f ($missingIpxe -join ', '))
    }

    if (-not $SkipBuild) {
        Write-Host '[1/2] Building release binaries (cargo build --release)...' -ForegroundColor Cyan
        cargo build --release
        if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed with exit code $LASTEXITCODE" }
    } else {
        Write-Host '[1/2] Skipping cargo build --release (-SkipBuild)...' -ForegroundColor Yellow
    }

    $isccCmd = Get-Command iscc -ErrorAction SilentlyContinue
    $iscc = if ($isccCmd) {
        $isccCmd.Source
    } else {
        @(
            'C:\Program Files (x86)\Inno Setup 6\ISCC.exe',
            'C:\Program Files\Inno Setup 6\ISCC.exe',
            (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe')
        ) | Where-Object { Test-Path $_ } | Select-Object -First 1
    }

    if (-not $iscc) {
        throw "Inno Setup 6 compiler (ISCC.exe) not found. Install via: winget install --id JRSoftware.InnoSetup --exact"
    }

    $issPath = Join-Path $repoRoot 'installer\ictd.iss'
    Write-Host "[2/2] Compiling installer with $iscc ..." -ForegroundColor Cyan
    & $iscc $issPath
    if ($LASTEXITCODE -ne 0) { throw "ISCC.exe failed with exit code $LASTEXITCODE" }

    $outExe = Join-Path $repoRoot 'dist\ICTDiskless-Setup-0.1.0.exe'
    if (-not (Test-Path $outExe)) {
        throw "Expected installer output not found: $outExe"
    }

    $item = Get-Item $outExe
    $hash = (Get-FileHash $outExe -Algorithm SHA256).Hash
    Write-Host ''
    Write-Host "Installer created: $($item.FullName)" -ForegroundColor Green
    Write-Host ("Size   : {0:N2} MB ({1} bytes)" -f ($item.Length / 1MB), $item.Length)
    Write-Host "SHA256 : $hash"
}
finally {
    Pop-Location
}
