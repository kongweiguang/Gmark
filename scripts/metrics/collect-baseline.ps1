# @author kongweiguang
<#
.SYNOPSIS
    收集 GMark 仓库的精确代码规模、依赖与测试体量基线指标。

.DESCRIPTION
    统一统计口径（原始物理行计数，区分 src/、tests/、benches/ 与 vendor/），
    确保 Wave 0 到 Wave 7 的重构前后对比基于同一脚本与同一规则，不依赖人工估算。
    默认将 JSON 结果写入 stdout 或指定的 -OutputPath，并在 -Summary 模式下输出可读摘要。
#>
[CmdletBinding()]
param(
    [string]$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path,
    [string]$OutputPath = '',
    [switch]$IncludePerCrate
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

# 统计单个文件或文件集合的物理行数；使用 StreamReader 避免大文件一次性加载为字符串数组。
function Get-LineCount {
    param([Parameter(Mandatory = $true)][string]$FilePath)
    $count = 0
    $reader = [System.IO.StreamReader]::new($FilePath)
    try {
        while ($null -ne $reader.ReadLine()) {
            $count++
        }
    }
    finally {
        $reader.Dispose()
    }
    return $count
}

# 递归枚举指定目录下的 Rust 文件；目录不存在时返回空数组，避免在精简后的仓库中报错。
function Get-RustFiles {
    param([Parameter(Mandatory = $true)][string]$Directory)
    if (-not (Test-Path -LiteralPath $Directory -PathType Container)) {
        return @()
    }
    return @(Get-ChildItem -LiteralPath $Directory -Recurse -File -Filter '*.rs')
}

# 计算文件集合的文件数、物理行总和与非空非纯注释近似代码行（仅作参考，主口径仍为物理行）。
function Measure-RustFileSet {
    param([object[]]$Files)
    $fileCount = 0
    $totalLines = 0
    foreach ($file in $Files) {
        $fileCount++
        $totalLines += Get-LineCount -FilePath $file.FullName
    }
    return [ordered]@{
        files = $fileCount
        loc   = $totalLines
    }
}

# 从根 Cargo.toml 提取 [workspace].members 列表，用于确定真实的 workspace crate 集合。
function Get-WorkspaceMembers {
    param([Parameter(Mandatory = $true)][string]$CargoTomlPath)
    $members = [System.Collections.Generic.List[string]]::new()
    $inWorkspace = $false
    $inMembers = $false
    foreach ($line in Get-Content -LiteralPath $CargoTomlPath) {
        $trimmed = $line.Trim()
        if ($trimmed -match '^\[([^\]]+)\]$') {
            $section = $Matches[1]
            $inWorkspace = ($section -eq 'workspace')
            $inMembers = $false
            continue
        }
        if ($inWorkspace -and $trimmed -match '^members\s*=\s*\[') {
            $inMembers = $true
            $bracketMatch = [regex]::Match($trimmed, '\[(.*)\]')
            if ($bracketMatch.Success) {
                $inlineContent = $bracketMatch.Groups[1].Value
                foreach ($itemMatch in [regex]::Matches($inlineContent, '"([^"]+)"')) {
                    $members.Add($itemMatch.Groups[1].Value)
                }
                $inMembers = $false
            }
            continue
        }
        if ($inMembers) {
            if ($trimmed -eq ']') {
                $inMembers = $false
                continue
            }
            $entryMatch = [regex]::Match($trimmed, '"([^"]+)"')
            if ($entryMatch.Success) {
                $members.Add($entryMatch.Groups[1].Value)
            }
        }
    }
    return @($members)
}

# 解析 Cargo.lock 中 [[package]] 数量及重复包名统计，避免依赖外部 cargo-tree 子命令即可离线对比。
function Measure-CargoLock {
    param([Parameter(Mandatory = $true)][string]$CargoLockPath)
    if (-not (Test-Path -LiteralPath $CargoLockPath -PathType Leaf)) {
        return [ordered]@{
            total_packages          = 0
            unique_package_names    = 0
            duplicate_package_names = 0
            duplicate_extra_entries = 0
        }
    }
    $counts = @{}
    $inPkg = $false
    $total = 0
    foreach ($line in Get-Content -LiteralPath $CargoLockPath) {
        $trimmed = $line.Trim()
        if ($trimmed -eq '[[package]]') {
            $inPkg = $true
            $total++
            continue
        }
        if ($inPkg -and $trimmed -match '^name\s*=\s*"([^"]+)"$') {
            $pkgName = $Matches[1]
            if ($counts.ContainsKey($pkgName)) {
                $counts[$pkgName] = $counts[$pkgName] + 1
            }
            else {
                $counts[$pkgName] = 1
            }
            $inPkg = $false
        }
    }
    $dupNames = 0
    $dupExtras = 0
    foreach ($entry in $counts.GetEnumerator()) {
        if ($entry.Value -gt 1) {
            $dupNames++
            $dupExtras += ($entry.Value - 1)
        }
    }
    return [ordered]@{
        total_packages          = $total
        unique_package_names    = $counts.Count
        duplicate_package_names = $dupNames
        duplicate_extra_entries = $dupExtras
    }
}

# 统计 Cargo 自动发现的集成测试二进制（各 crate tests/*.rs，不含 common/ 等子目录与 lib/bin 单元测试）。
function Get-TestBinaryCount {
    param(
        [Parameter(Mandatory = $true)][string]$Root,
        [Parameter(Mandatory = $true)][string[]]$Members
    )
    $count = 0
    foreach ($member in $Members) {
        $memberDir = if ($member -eq '.') { $Root } else { Join-Path $Root $member }
        $testsDir = Join-Path $memberDir 'tests'
        if (Test-Path -LiteralPath $testsDir -PathType Container) {
            $topLevel = @(Get-ChildItem -LiteralPath $testsDir -File -Filter '*.rs')
            $count += $topLevel.Count
        }
    }
    return $count
}

# 审计 benches/*.rs 是否实际导入 gmark_* 生产 crate，而非使用 inline Mock。
function Measure-Benches {
    param([Parameter(Mandatory = $true)][string]$Root)
    $benchesDir = Join-Path $Root 'benches'
    $allFiles = Get-RustFiles -Directory $benchesDir
    $topLevel = @(if (Test-Path -LiteralPath $benchesDir -PathType Container) {
            Get-ChildItem -LiteralPath $benchesDir -File -Filter '*.rs'
        })
    $realCount = 0
    $mockCount = 0
    foreach ($file in $topLevel) {
        $content = Get-Content -LiteralPath $file.FullName -Raw
        $usesGmark = $content -match '\bgmark_[a-z0-9_]+\b'
        if ($usesGmark) {
            $realCount++
        }
        else {
            $mockCount++
        }
    }
    $benchTotals = Measure-RustFileSet -Files $allFiles
    return [ordered]@{
        targets_total        = $topLevel.Count
        targets_real_code    = $realCount
        targets_without_gmark = $mockCount
        files                = $benchTotals.files
        loc                  = $benchTotals.loc
    }
}

# 统计人为拆分产生的 *_parts 目录及其中 Rust 文件数。
function Measure-PartsDirectories {
    param(
        [Parameter(Mandatory = $true)][string]$Root,
        [Parameter(Mandatory = $true)][string[]]$Members
    )
    $partDirs = [System.Collections.Generic.List[string]]::new()
    $partFiles = 0
    foreach ($member in $Members) {
        $memberDir = if ($member -eq '.') { $Root } else { Join-Path $Root $member }
        $srcDir = Join-Path $memberDir 'src'
        if (-not (Test-Path -LiteralPath $srcDir -PathType Container)) {
            continue
        }
        foreach ($dir in Get-ChildItem -LiteralPath $srcDir -Recurse -Directory -Filter '*_parts') {
            $partDirs.Add($dir.FullName)
            $partFiles += @(Get-RustFiles -Directory $dir.FullName).Count
        }
    }
    return [ordered]@{
        directories = $partDirs.Count
        rs_files    = $partFiles
    }
}

$repoFull = (Resolve-Path -LiteralPath $RepoRoot).Path
$cargoToml = Join-Path $repoFull 'Cargo.toml'
$cargoLock = Join-Path $repoFull 'Cargo.lock'
$members = Get-WorkspaceMembers -CargoTomlPath $cargoToml

$srcFilesTotal = [System.Collections.Generic.List[object]]::new()
$testsFilesTotal = [System.Collections.Generic.List[object]]::new()
$perCrate = [System.Collections.Generic.List[object]]::new()

foreach ($member in $members) {
    $memberDir = if ($member -eq '.') { $repoFull } else { Join-Path $repoFull $member }
    $srcFiles = Get-RustFiles -Directory (Join-Path $memberDir 'src')
    $testFiles = Get-RustFiles -Directory (Join-Path $memberDir 'tests')

    foreach ($f in $srcFiles) { $srcFilesTotal.Add($f) }
    foreach ($f in $testFiles) { $testsFilesTotal.Add($f) }

    if ($IncludePerCrate) {
        $srcStats = Measure-RustFileSet -Files $srcFiles
        $testStats = Measure-RustFileSet -Files $testFiles
        $perCrate.Add([ordered]@{
                member      = $member
                src_files   = $srcStats.files
                src_loc     = $srcStats.loc
                tests_files = $testStats.files
                tests_loc   = $testStats.loc
            })
    }
}

$srcTotals = Measure-RustFileSet -Files $srcFilesTotal.ToArray()
$testTotals = Measure-RustFileSet -Files $testsFilesTotal.ToArray()
$benchStats = Measure-Benches -Root $repoFull
$partsStats = Measure-PartsDirectories -Root $repoFull -Members $members
$lockStats = Measure-CargoLock -CargoLockPath $cargoLock
$testBinaries = Get-TestBinaryCount -Root $repoFull -Members $members

$vendorFiles = Get-RustFiles -Directory (Join-Path $repoFull 'vendor')
$vendorStats = Measure-RustFileSet -Files $vendorFiles

$gitCommit = ''
try {
    $gitCommit = (& git -C $repoFull rev-parse --short HEAD 2>$null).Trim()
}
catch {
    $gitCommit = 'unknown'
}

$result = [ordered]@{
    schema_version    = 1
    captured_at_utc   = [DateTime]::UtcNow.ToString('o')
    git_commit        = $gitCommit
    loc_definition    = 'physical lines in *.rs files (excluding vendor/ from production totals)'
    workspace_members = $members.Count
    production_src    = $srcTotals
    tests             = [ordered]@{
        files         = $testTotals.files
        loc           = $testTotals.loc
        test_binaries = $testBinaries
    }
    benches           = $benchStats
    total_src_tests   = [ordered]@{
        files = $srcTotals.files + $testTotals.files
        loc   = $srcTotals.loc + $testTotals.loc
    }
    parts_directories = $partsStats
    cargo_lock        = $lockStats
    vendor            = $vendorStats
}

if ($IncludePerCrate) {
    $result['per_crate'] = $perCrate
}

$json = $result | ConvertTo-Json -Depth 6
if (-not [string]::IsNullOrWhiteSpace($OutputPath)) {
    $parent = Split-Path -Parent $OutputPath
    if (-not [string]::IsNullOrWhiteSpace($parent) -and -not (Test-Path -LiteralPath $parent)) {
        New-Item -ItemType Directory -Path $parent -Force | Out-Null
    }
    Set-Content -LiteralPath $OutputPath -Value $json -Encoding UTF8
}

Write-Output $json
