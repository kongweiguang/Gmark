# @author kongweiguang

# Recompute benchmark summary JSON from existing raw-samples.jsonl files without
# mutating the raw evidence. Runs are read once for hashing, parsed in memory,
# and the raw hashes are rechecked before writing the derived summary.

[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string[]]$RunDirectory,
    [Parameter(Mandatory = $true)][string]$FixtureManifestPath,
    [Parameter(Mandatory = $true)][string]$BaselineBuildPath,
    [Parameter(Mandatory = $true)][string]$OutputPath,
    [string]$InvalidSamplesPath = ''
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
# Accept both PowerShell array binding and a single comma-separated CLI value.
$RunDirectory = @($RunDirectory | ForEach-Object { $_ -split ',' } | ForEach-Object { $_.Trim().Trim('"') } | Where-Object { $_ })
if ($RunDirectory.Count -eq 0) { throw 'RunDirectory must contain at least one run directory' }
. (Join-Path $PSScriptRoot 'GMarkBenchCommon.ps1')

$summaryPath = [IO.Path]::GetFullPath($OutputPath)
$summaryParent = [IO.Path]::GetDirectoryName($summaryPath)
if (-not (Test-Path -LiteralPath $summaryParent -PathType Container)) {
    New-Item -ItemType Directory -Path $summaryParent -ErrorAction Stop | Out-Null
}
$manifest = Get-Content -LiteralPath ([IO.Path]::GetFullPath($FixtureManifestPath)) -Raw | ConvertFrom-Json
$build = Get-Content -LiteralPath ([IO.Path]::GetFullPath($BaselineBuildPath)) -Raw | ConvertFrom-Json

$records = [Collections.Generic.List[object]]::new()
$sourceRuns = [Collections.Generic.List[string]]::new()
$rawDirectories = [Collections.Generic.List[string]]::new()
$rawHashesBefore = [ordered]@{}
$rawHashesAfter = [ordered]@{}
foreach ($directory in $RunDirectory) {
    $fullDirectory = [IO.Path]::GetFullPath($directory)
    if (-not (Test-Path -LiteralPath $fullDirectory -PathType Container)) {
        throw "Run directory not found: $fullDirectory"
    }
    $rawPath = Join-Path $fullDirectory 'raw-samples.jsonl'
    if (-not (Test-Path -LiteralPath $rawPath -PathType Leaf)) {
        throw "Raw samples not found: $rawPath"
    }
    $runName = Split-Path -Leaf $fullDirectory
    $sourceRuns.Add($runName)
    $rawDirectories.Add($fullDirectory)
    $rawHashesBefore[$rawPath] = Get-BenchFileSha256 -Path $rawPath
    foreach ($line in Get-Content -LiteralPath $rawPath) {
        if ([string]::IsNullOrWhiteSpace($line)) { continue }
        $record = $line | ConvertFrom-Json
        $record | Add-Member -NotePropertyName run -NotePropertyValue $runName -Force
        $records.Add($record)
    }
    $rawHashesAfter[$rawPath] = Get-BenchFileSha256 -Path $rawPath
    if ($rawHashesBefore[$rawPath] -ne $rawHashesAfter[$rawPath]) {
        throw "Raw sample file changed while reading: $rawPath"
    }
}

$buildExecutable = Get-BenchRecordField -Record $build -Name 'executable_path'
$buildSha = Get-BenchRecordField -Record $build -Name 'executable_sha256'
if ([string]::IsNullOrWhiteSpace($buildExecutable)) { $buildExecutable = $null }
if ([string]::IsNullOrWhiteSpace($buildSha)) { $buildSha = $null }
$metadata = [ordered]@{
    source_runs = $sourceRuns.ToArray()
    baseline_executable = $buildExecutable
    baseline_sha256 = $buildSha
    generated_at_utc = [DateTime]::UtcNow.ToString('o')
    fixture_manifest = $manifest
    baseline_build = $build
    raw_run_directories = $rawDirectories.ToArray()
    raw_sources_sha256 = $rawHashesBefore
}
$summary = New-BenchSummary -Records $records.ToArray() -Metadata $metadata
$null = Assert-BenchSummaryConsistency -Summary $summary
Write-BenchSummaryFiles -Summary $summary -SummaryPath $summaryPath -InvalidSamplesPath $InvalidSamplesPath

# Recheck raw hashes after writing so the recomputation itself is auditable.
foreach ($rawPath in $rawHashesBefore.Keys) {
    $after = Get-BenchFileSha256 -Path $rawPath
    if ($after -ne $rawHashesBefore[$rawPath]) {
        throw "Raw sample file changed during recomputation: $rawPath"
    }
}
Write-Output "summary=$summaryPath"
Write-Output "records=$($summary.records_total) ok=$($summary.status_counts.ok) meta=$($summary.status_counts.meta) invalid=$($summary.invalid_sample_count)"
