# @author kongweiguang

[CmdletBinding()]
param(
    [string]$Target = 'x86_64-pc-windows-msvc',
    [string]$Version = '',
    [switch]$Force
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

# Rationale: CI and local development share a pinned default version for reproducible builds, while a parameter or environment variable can temporarily switch versions for validation.
function Resolve-PdfiumVersion {
    param([string]$ExplicitVersion)

    $raw = if (-not [string]::IsNullOrWhiteSpace($ExplicitVersion)) {
        $ExplicitVersion.Trim()
    } elseif (-not [string]::IsNullOrWhiteSpace($env:PDFIUM_VERSION)) {
        $env:PDFIUM_VERSION.Trim()
    } else {
        '7881'
    }

    if ($raw -match '^(?:chromium/)?([0-9]+)$') {
        return $Matches[1]
    }
    throw "Invalid PDFium version '$raw'. Expected a Chromium build number such as '7881'."
}

# Rationale: explicitly map the Rust target triple to pdfium-binaries release packages and in-archive paths, avoiding guess-based naming that could download the wrong architecture library.
function Resolve-PdfiumTargetSpec {
    param([string]$TargetTriple)

    switch ($TargetTriple) {
        'x86_64-pc-windows-msvc' {
            return [PSCustomObject]@{
                AssetName      = 'pdfium-win-x64.tgz'
                ArchiveLibPath = 'bin\pdfium.dll'
                OutputLibName  = 'pdfium.dll'
            }
        }
        'aarch64-pc-windows-msvc' {
            return [PSCustomObject]@{
                AssetName      = 'pdfium-win-arm64.tgz'
                ArchiveLibPath = 'bin\pdfium.dll'
                OutputLibName  = 'pdfium.dll'
            }
        }
        default {
            throw "Unsupported Windows PDFium target '$TargetTriple'. Supported targets: x86_64-pc-windows-msvc, aarch64-pc-windows-msvc."
        }
    }
}

$resolvedVersion = Resolve-PdfiumVersion -ExplicitVersion $Version
$spec = Resolve-PdfiumTargetSpec -TargetTriple $Target
$repository = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$destinationDir = Join-Path $repository (Join-Path 'vendor\pdfium' $Target)
$destinationLib = Join-Path $destinationDir $spec.OutputLibName
$destinationLicense = Join-Path $destinationDir 'LICENSE.pdfium'

if (-not $Force -and
    (Test-Path -LiteralPath $destinationLib -PathType Leaf) -and
    (Test-Path -LiteralPath $destinationLicense -PathType Leaf) -and
    ((Get-Item -LiteralPath $destinationLib).Length -gt 0) -and
    ((Get-Item -LiteralPath $destinationLicense).Length -gt 0)) {
    Write-Host "PDFium already present at $destinationDir (skipping download; pass -Force to refresh)."
    return
}

$tarCommand = Get-Command tar -ErrorAction SilentlyContinue
if ($null -eq $tarCommand) {
    throw 'tar executable is required to extract pdfium-binaries archives.'
}

$downloadUrl = "https://github.com/bblanchon/pdfium-binaries/releases/download/chromium%2F$resolvedVersion/$($spec.AssetName)"
$tempDir = Join-Path ([IO.Path]::GetTempPath()) ("gmark-pdfium-" + [Guid]::NewGuid().ToString('N'))

try {
    $extractDir = Join-Path $tempDir 'extract'
    $archivePath = Join-Path $tempDir $spec.AssetName
    New-Item -ItemType Directory -Path $extractDir -Force | Out-Null

    Write-Host "Downloading PDFium chromium/$resolvedVersion for $Target from $downloadUrl ..."
    $invokeParams = @{
        Uri     = $downloadUrl
        OutFile = $archivePath
    }
    if ($PSVersionTable.PSEdition -eq 'Desktop') {
        $invokeParams['UseBasicParsing'] = $true
    }
    Invoke-WebRequest @invokeParams

    & $tarCommand.Source -xzf $archivePath -C $extractDir
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to extract $archivePath (tar exit code $LASTEXITCODE)."
    }

    $extractedLib = Join-Path $extractDir $spec.ArchiveLibPath
    $extractedLicense = Join-Path $extractDir 'LICENSE'
    if (-not (Test-Path -LiteralPath $extractedLib -PathType Leaf)) {
        throw "Expected library missing from archive: $($spec.ArchiveLibPath)"
    }
    if (-not (Test-Path -LiteralPath $extractedLicense -PathType Leaf)) {
        throw 'Expected LICENSE file missing from archive.'
    }

    New-Item -ItemType Directory -Path $destinationDir -Force | Out-Null
    Copy-Item -LiteralPath $extractedLib -Destination $destinationLib -Force
    Copy-Item -LiteralPath $extractedLicense -Destination $destinationLicense -Force

    $libSize = (Get-Item -LiteralPath $destinationLib).Length
    $licenseSize = (Get-Item -LiteralPath $destinationLicense).Length
    Write-Host "Installed PDFium chromium/$resolvedVersion to $destinationDir ($($spec.OutputLibName): $libSize bytes, LICENSE.pdfium: $licenseSize bytes)."
} finally {
    if (Test-Path -LiteralPath $tempDir) {
        Remove-Item -LiteralPath $tempDir -Recurse -Force
    }
}
