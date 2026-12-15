# @author kongweiguang

# Shared safety, ownership, cleanup, and summary helpers for the GMark editor
# benchmark scripts. Kept independent from GPUI/desktop execution so the same
# code can be exercised by a small isolated self-test without launching the app.

function Get-BenchPathRoot {
    param([Parameter(Mandatory = $true)][string]$Path)
    # Normalize once so containment checks cannot be fooled by trailing slashes,
    # relative segments, alternate separators, or mixed case on Windows.
    if ([string]::IsNullOrWhiteSpace($Path)) { throw 'Path must not be empty' }
    $full = [IO.Path]::GetFullPath($Path)
    $root = [IO.Path]::GetPathRoot($full)
    if ([string]::IsNullOrWhiteSpace($root)) { throw "Path must be absolute: $Path" }
    while ($full.Length -gt $root.Length -and ($full.EndsWith('\') -or $full.EndsWith('/'))) {
        $full = $full.Substring(0, $full.Length - 1)
    }
    return $full
}

function Test-BenchPathWithin {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][string]$Root
    )
    # Compare complete path components rather than string prefixes so C:\Temp\abc
    # cannot be mistaken for C:\Temp\a or C:\Temp\abc-other.
    $full = Get-BenchPathRoot -Path $Path
    $base = Get-BenchPathRoot -Path $Root
    $prefix = if ($base.EndsWith('\')) { $base } else { $base + '\' }
    return $full.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase)
}

function Assert-BenchNoReparseAncestry {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][string]$TempRoot
    )
    # Walk existing ancestors up to the system temp root and reject any reparse
    # point (junction or symlink). Missing leaf components are allowed while a
    # new profile is being created; the parent chain must still be real.
    $full = Get-BenchPathRoot -Path $Path
    $temp = Get-BenchPathRoot -Path $TempRoot
    if (-not (Test-BenchPathWithin -Path $full -Root $temp)) {
        throw "Path is outside the temporary root: $full (root: $temp)"
    }
    $cursor = $full
    while ($true) {
        if (Test-Path -LiteralPath $cursor) {
            $item = Get-Item -LiteralPath $cursor -Force -ErrorAction Stop
            if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
                throw "Refusing reparse point in benchmark path ancestry: $cursor"
            }
        }
        if ([string]::Equals($cursor, $temp, [StringComparison]::OrdinalIgnoreCase)) { break }
        $parent = [IO.Path]::GetDirectoryName($cursor)
        if ([string]::IsNullOrWhiteSpace($parent) -or
            [string]::Equals($parent, $cursor, [StringComparison]::OrdinalIgnoreCase) -or
            (-not (Test-BenchPathWithin -Path $parent -Root $temp) -and
                -not [string]::Equals($parent, $temp, [StringComparison]::OrdinalIgnoreCase))) {
            throw "Path escaped the temporary root while checking ancestry: $full"
        }
        $cursor = $parent
    }
}

if (-not ('GMarkBenchReparseNative' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;

public static class GMarkBenchReparseNative {
    public const uint IO_REPARSE_TAG_AF_UNIX = 0x80000023;
    private const uint FILE_READ_ATTRIBUTES = 0x00000080;
    private const uint FILE_SHARE_ALL = 0x00000007;
    private const uint OPEN_EXISTING = 3;
    private const uint FILE_FLAG_BACKUP_SEMANTICS = 0x02000000;
    private const uint FILE_FLAG_OPEN_REPARSE_POINT = 0x00200000;
    private const int FileAttributeTagInfo = 9;

    [StructLayout(LayoutKind.Sequential)]
    private struct FILE_ATTRIBUTE_TAG_INFO {
        public uint FileAttributes;
        public uint ReparseTag;
    }

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr CreateFileW(
        string lpFileName,
        uint dwDesiredAccess,
        uint dwShareMode,
        IntPtr lpSecurityAttributes,
        uint dwCreationDisposition,
        uint dwFlagsAndAttributes,
        IntPtr hTemplateFile);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool GetFileInformationByHandleEx(
        IntPtr hFile,
        int fileInformationClass,
        out FILE_ATTRIBUTE_TAG_INFO fileInformation,
        uint bufferSize);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool CloseHandle(IntPtr hObject);

    // Query the reparse tag on the entry itself (OPEN_REPARSE_POINT prevents
    // following symlinks/junctions). Throws on any Win32 failure so callers fail
    // closed instead of guessing from the name or extension.
    public static uint GetReparseTag(string path) {
        IntPtr handle = CreateFileW(
            path,
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_ALL,
            IntPtr.Zero,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            IntPtr.Zero);
        if (handle == new IntPtr(-1)) {
            throw new Win32Exception(
                Marshal.GetLastWin32Error(),
                "CreateFileW failed while querying reparse tag: " + path);
        }
        try {
            FILE_ATTRIBUTE_TAG_INFO info;
            uint size = (uint)Marshal.SizeOf(typeof(FILE_ATTRIBUTE_TAG_INFO));
            if (!GetFileInformationByHandleEx(handle, FileAttributeTagInfo, out info, size)) {
                throw new Win32Exception(
                    Marshal.GetLastWin32Error(),
                    "GetFileInformationByHandleEx failed while querying reparse tag: " + path);
            }
            return info.ReparseTag;
        }
        finally {
            CloseHandle(handle);
        }
    }
}
'@
}

function Get-BenchReparseTag {
    param([Parameter(Mandatory = $true)][string]$Path)
    # Resolve through the exact IO_REPARSE_TAG_* value rather than a file-name
    # or extension allowlist; query errors propagate and keep cleanup fail-closed.
    $full = Get-BenchPathRoot -Path $Path
    return [uint32][GMarkBenchReparseNative]::GetReparseTag($full)
}

function Test-BenchAllowedProfileReparse {
    param([Parameter(Mandatory = $true)][uint32]$Tag)
    # Only a non-directory AF_UNIX socket reparse tag is safe to remove inside an
    # owned profile. Symlinks, directory junctions and unknown reparse tags stay rejected.
    return ($Tag -eq [uint32]2147483683)
}

function Assert-BenchTreeHasNoReparse {
    param([Parameter(Mandatory = $true)][string]$Path)
    # A profile tree must not contain junctions/symlinks before recursive removal.
    # Windows AF_UNIX sockets are tagged IO_REPARSE_TAG_AF_UNIX (0x80000023) and
    # are not redirects; allow only that exact non-directory tag and reject every
    # other reparse point, never descending into one.
    if (-not (Test-Path -LiteralPath $Path -PathType Container)) {
        throw "Expected profile directory does not exist: $Path"
    }
    $stack = [Collections.Generic.Stack[string]]::new()
    $stack.Push((Get-BenchPathRoot -Path $Path))
    while ($stack.Count -gt 0) {
        $directory = $stack.Pop()
        $info = [IO.DirectoryInfo]::new($directory)
        foreach ($entry in $info.EnumerateFileSystemInfos()) {
            if (($entry.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
                $tag = Get-BenchReparseTag -Path $entry.FullName
                $isDirectory = (($entry.Attributes -band [IO.FileAttributes]::Directory) -ne 0)
                if (-not $isDirectory -and (Test-BenchAllowedProfileReparse -Tag $tag)) {
                    continue
                }
                throw "Refusing reparse point inside benchmark profile: $($entry.FullName) (tag=0x$('{0:X8}' -f $tag), directory=$isDirectory)"
            }
            if ($entry -is [IO.DirectoryInfo]) { $stack.Push($entry.FullName) }
        }
    }
}

function New-BenchProfileState {
    param(
        [Parameter(Mandatory = $true)][string]$ProfileRoot,
        [string]$SystemTempRoot = [IO.Path]::GetTempPath(),
        [string]$RunId = [Guid]::NewGuid().ToString('N')
    )
    # Ownership is scoped to this process/run. Only paths registered here can be
    # released; callers cannot pass an arbitrary directory to recursive cleanup.
    $root = Get-BenchPathRoot -Path $ProfileRoot
    $temp = Get-BenchPathRoot -Path $SystemTempRoot
    if (-not (Test-BenchPathWithin -Path $root -Root $temp)) {
        throw "Profile root is outside the temporary root: $root (temp: $temp)"
    }
    Assert-BenchNoReparseAncestry -Path $root -TempRoot $temp
    if (Test-Path -LiteralPath $root) {
        $item = Get-Item -LiteralPath $root -Force -ErrorAction Stop
        if (-not $item.PSIsContainer) { throw "Profile root is not a directory: $root" }
    }
    else {
        New-Item -ItemType Directory -Path $root -ErrorAction Stop | Out-Null
    }
    Assert-BenchNoReparseAncestry -Path $root -TempRoot $temp
    return @{
        ProfileRoot = $root
        SystemTempRoot = $temp
        RunId = $RunId
        Owned = @{}
        Kept = [Collections.Generic.List[string]]::new()
        Released = [Collections.Generic.List[string]]::new()
    }
}

function New-BenchOwnedProfile {
    param([Parameter(Mandatory = $true)][hashtable]$State)
    # 12 hex characters keep the AF_UNIX socket path within its 107-byte Windows
    # limit while providing 48 bits of uniqueness. Each collision is rejected
    # (never reused or overwritten) and a fresh identifier is generated.
    $profilePattern = '^[0-9a-f]{12}$'
    for ($attempt = 0; $attempt -lt 32; $attempt++) {
        $leaf = [Guid]::NewGuid().ToString('N').Substring(0, 12)
        if ($leaf -notmatch $profilePattern) { throw "Invalid generated profile name: $leaf" }
        $path = Join-Path $State.ProfileRoot $leaf
        if (Test-Path -LiteralPath $path) { continue }
        # Match the longest observed AF_UNIX IPC socket shape before creating a
        # profile; failing early here is safer than a late single-instance error.
        $socketProbe = Join-Path $path 'tmp\gmi-0123456789abcdef01234567.sock'
        if ($socketProbe.Length -gt 107) {
            throw "Profile path is too long for the Windows AF_UNIX IPC limit ($($socketProbe.Length) > 107 bytes): $path"
        }
        Assert-BenchNoReparseAncestry -Path $path -TempRoot $State.SystemTempRoot
        try {
            New-Item -ItemType Directory -Path $path -ErrorAction Stop | Out-Null
        }
        catch {
            # A concurrent creator won this name; never reuse it.
            if (Test-Path -LiteralPath $path) { continue }
            throw
        }
        $full = Get-BenchPathRoot -Path $path
        if (-not (Test-BenchPathWithin -Path $full -Root $State.ProfileRoot)) {
            throw "Created profile escaped the profile root: $full"
        }
        Assert-BenchNoReparseAncestry -Path $full -TempRoot $State.SystemTempRoot
        $entry = [pscustomobject]@{
            Path = $full
            Leaf = $leaf
            RunId = $State.RunId
            Status = 'owned'
            CreatedAtUtc = [DateTime]::UtcNow.ToString('o')
        }
        $State.Owned[$full] = $entry
        return $full
    }
    throw 'Unable to allocate a unique benchmark profile after 32 attempts'
}

function Assert-BenchOwnedProfile {
    param(
        [Parameter(Mandatory = $true)][hashtable]$State,
        [Parameter(Mandatory = $true)][string]$Path
    )
    # Refuse invalid, external, unowned, released, missing, or reparse-pointed
    # targets before any recursive operation. Errors are never swallowed.
    $full = Get-BenchPathRoot -Path $Path
    if (-not (Test-BenchPathWithin -Path $full -Root $State.ProfileRoot)) {
        throw "Refusing to clean path outside this run's profile root: $full"
    }
    if ([string]::Equals($full, $State.ProfileRoot, [StringComparison]::OrdinalIgnoreCase)) {
        throw "Refusing to clean the profile root itself: $full"
    }
    $leaf = Split-Path -Leaf $full
    if ($leaf -notmatch '^[0-9a-f]{12}$') {
        throw "Refusing to clean invalid profile name: $leaf"
    }
    if (-not $State.Owned.ContainsKey($full)) {
        throw "Refusing to clean a path not owned by run $($State.RunId): $full"
    }
    $entry = $State.Owned[$full]
    if ([string]$entry.RunId -ne [string]$State.RunId) {
        throw "Refusing to clean a profile owned by another run: $full"
    }
    if ([string]$entry.Status -ne 'owned') {
        throw "Profile is not in an active owned state ($($entry.Status)): $full"
    }
    if (-not (Test-Path -LiteralPath $full -PathType Container)) {
        throw "Owned profile target is missing or not a directory: $full"
    }
    Assert-BenchNoReparseAncestry -Path $full -TempRoot $State.SystemTempRoot
    Assert-BenchTreeHasNoReparse -Path $full
    return $entry
}

function Release-BenchOwnedProfile {
    param(
        [Parameter(Mandatory = $true)][hashtable]$State,
        [Parameter(Mandatory = $true)][string]$Path,
        [switch]$Keep
    )
    # KeepProfiles intentionally retains an owned directory and marks it kept;
    # normal cleanup removes exactly one validated tree and verifies it is gone.
    # No -ErrorAction SilentlyContinue and no catch block hides a deletion failure.
    $full = Get-BenchPathRoot -Path $Path
    $entry = Assert-BenchOwnedProfile -State $State -Path $full
    if ($Keep) {
        $entry.Status = 'kept'
        $State.Kept.Add($full)
        return [pscustomobject]@{ Path = $full; Kept = $true; Removed = $false }
    }
    Remove-Item -LiteralPath $full -Recurse -Force -ErrorAction Stop
    if (Test-Path -LiteralPath $full) {
        throw "Owned profile still exists after removal: $full"
    }
    $State.Owned.Remove($full)
    $State.Released.Add($full)
    return [pscustomobject]@{ Path = $full; Kept = $false; Removed = $true }
}

function New-BenchDriverAssemblyPath {
    param(
        [Parameter(Mandatory = $true)][string]$BinRoot,
        [Parameter(Mandatory = $true)][string]$RunId,
        [string]$SystemTempRoot = [IO.Path]::GetTempPath()
    )
    # Use a per-run filename under the temp bench bin directory. No fixed DLL is
    # ever deleted or overwritten, so parallel benchmark runs cannot evict each
    # other's loaded assembly.
    if ([string]::IsNullOrWhiteSpace($RunId)) { throw 'RunId must not be empty' }
    $root = Get-BenchPathRoot -Path $BinRoot
    $temp = Get-BenchPathRoot -Path $SystemTempRoot
    if (-not (Test-BenchPathWithin -Path $root -Root $temp)) {
        throw "Driver assembly directory is outside the temporary root: $root"
    }
    Assert-BenchNoReparseAncestry -Path $root -TempRoot $temp
    if (Test-Path -LiteralPath $root) {
        $item = Get-Item -LiteralPath $root -Force -ErrorAction Stop
        if (-not $item.PSIsContainer) { throw "Driver assembly root is not a directory: $root" }
    }
    else {
        New-Item -ItemType Directory -Path $root -ErrorAction Stop | Out-Null
    }
    Assert-BenchNoReparseAncestry -Path $root -TempRoot $temp
    $name = "GMarkBenchDriver-$RunId.dll"
    if ($name -notmatch '^GMarkBenchDriver-[0-9a-fA-F]{32}\.dll$') { throw "Invalid driver assembly name: $name" }
    $path = Join-Path $root $name
    if (Test-Path -LiteralPath $path) {
        throw "Refusing to reuse existing driver assembly path: $path"
    }
    return $path
}

function Get-BenchFileSha256 {
    param([Parameter(Mandatory = $true)][string]$Path)
    # Hash helper shared by main runs and raw-summary recomputation so fixture,
    # executable, and raw-sample provenance use one implementation.
    $sha = [Security.Cryptography.SHA256]::Create()
    $stream = [IO.File]::OpenRead($Path)
    try {
        return ([BitConverter]::ToString($sha.ComputeHash($stream)) -replace '-', '').ToLowerInvariant()
    }
    finally {
        $sha.Dispose()
        $stream.Dispose()
    }
}

function Get-BenchRecordField {
    param($Record, [string]$Name)
    if ($null -eq $Record) { return $null }
    if ($Record -is [Collections.IDictionary]) {
        if ($Record.Contains($Name)) { return $Record[$Name] }
        return $null
    }
    $property = $Record.PSObject.Properties[$Name]
    if ($null -eq $property) { return $null }
    return $property.Value
}

function Get-BenchObjectNames {
    param($Object)
    # Enumerate keys/properties without touching a missing .Name property under
    # StrictMode, especially for empty PSCustomObject metrics.
    $names = [Collections.Generic.List[string]]::new()
    if ($null -eq $Object) { return $names.ToArray() }
    if ($Object -is [Collections.IDictionary]) {
        foreach ($key in $Object.Keys) { $names.Add([string]$key) }
    }
    else {
        foreach ($property in $Object.PSObject.Properties) { $names.Add([string]$property.Name) }
    }
    return $names.ToArray()
}

function Get-BenchMetricEntries {
    param($Metrics)
    $entries = [Collections.Generic.List[object]]::new()
    if ($null -eq $Metrics) { return @() }
    if ($Metrics -is [Collections.IDictionary]) {
        foreach ($key in $Metrics.Keys) {
            $entries.Add([pscustomobject]@{ Name = [string]$key; Value = $Metrics[$key] })
        }
    }
    else {
        foreach ($property in $Metrics.PSObject.Properties) {
            $entries.Add([pscustomobject]@{ Name = [string]$property.Name; Value = $property.Value })
        }
    }
    return $entries.ToArray()
}

function Test-BenchLegacyMetaRecord {
    param($Record, [string]$Location, $MetricEntries)
    # Old raw files recorded typing completion counters as status=ok. Recognize
    # only that narrow shape so those records never inflate successful timing
    # sample counts; new runs emit status=meta explicitly.
    if ([string](Get-BenchRecordField $Record 'status') -ne 'ok') { return $false }
    if ($Location -notmatch '_completed$') { return $false }
    $names = @($MetricEntries | ForEach-Object { $_.Name })
    if ($names -notcontains 'completed_samples' -or $names -notcontains 'requested_samples') { return $false }
    foreach ($forbidden in @('elapsed_ms','host_roundtrip_ms','poll_ms','first_change_ms','first_window_ms','workbench_ready_ms','accessible_ready_ms','open_plan_elapsed_ms','rss_bytes','private_bytes','close_ms','exit_ms')) {
        if ($names -contains $forbidden) { return $false }
    }
    return $true
}

function Get-BenchPercentile {
    param([double[]]$Values, [double]$Percentile)
    # Nearest-rank percentile shared by summary generation and tests.
    if ($null -eq $Values -or $Values.Count -eq 0) { return $null }
    $sorted = @($Values | Sort-Object)
    $index = [Math]::Ceiling($Percentile * $sorted.Count) - 1
    return $sorted[[Math]::Max(0, [Math]::Min($index, $sorted.Count - 1))]
}

$script:BenchStableP95MinSamples = 10

function New-BenchSummary {
    param(
        [Parameter(Mandatory = $true)][object[]]$Records,
        [hashtable]$Metadata = @{}
    )
    # Successful latency percentiles include status=ok samples only. Timeout,
    # failed, error, and meta records are counted separately and invalid records
    # are copied into an independent invalid_samples array for reporting.
    # Percentile numbers stay backward-compatible for old summaries, but P95
    # target conclusions require n>=10 (n=1 p95=max is descriptive, not stable).
    $groups = @{}
    $invalidSamples = [Collections.Generic.List[object]]::new()
    $statusCounts = [ordered]@{ ok = 0; meta = 0; invalid = 0; timeout = 0; failed = 0; error = 0; other = 0 }
    $considered = 0
    foreach ($record in $Records) {
        $scenario = [string](Get-BenchRecordField $record 'scenario')
        if ($scenario -eq 'warmup') { continue }
        $considered++
        $groupKey = [string](Get-BenchRecordField $record 'group')
        if (-not $groups.ContainsKey($groupKey)) {
            $groups[$groupKey] = @{
                total = 0; ok = 0; meta = 0; invalid = 0; timeout = 0; failed = 0; error = 0; other = 0
                okWithNumericMetrics = 0; values = @{}
            }
        }
        $entry = $groups[$groupKey]
        $entry.total++
        $status = [string](Get-BenchRecordField $record 'status')
        $location = [string](Get-BenchRecordField $record 'location')
        $metricsRaw = Get-BenchRecordField $record 'metrics'
        $metricEntries = @(Get-BenchMetricEntries -Metrics $metricsRaw)
        $isMeta = ($status -eq 'meta') -or (Test-BenchLegacyMetaRecord -Record $record -Location $location -MetricEntries $metricEntries)
        if ($status -eq 'ok' -and -not $isMeta) {
            $entry.ok++
            $statusCounts.ok++
            $hasNumeric = $false
            foreach ($metric in $metricEntries) {
                $value = $metric.Value
                if ($null -eq $value -or $value -is [bool]) { continue }
                if ($value -is [int] -or $value -is [long] -or $value -is [byte] -or $value -is [int16] -or
                    $value -is [double] -or $value -is [single] -or $value -is [decimal]) {
                    $hasNumeric = $true
                    if (-not $entry.values.ContainsKey($metric.Name)) {
                        $entry.values[$metric.Name] = [Collections.Generic.List[double]]::new()
                    }
                    $entry.values[$metric.Name].Add([double]$value)
                }
            }
            if ($hasNumeric) { $entry.okWithNumericMetrics++ }
        }
        elseif ($isMeta) {
            $entry.meta++
            $statusCounts.meta++
        }
        else {
            $entry.invalid++
            $statusCounts.invalid++
            if ($status -eq 'timeout') {
                $entry.timeout++; $statusCounts.timeout++
            }
            elseif ($status -eq 'failed') {
                $entry.failed++; $statusCounts.failed++
            }
            elseif ($status -eq 'error') {
                $entry.error++; $statusCounts.error++
            }
            else {
                $entry.other++; $statusCounts.other++
            }
            $invalidSamples.Add([ordered]@{
                run = (Get-BenchRecordField $record 'run')
                scenario = $scenario
                group = $groupKey
                fixture = [string](Get-BenchRecordField $record 'fixture')
                fixture_bytes = (Get-BenchRecordField $record 'fixture_bytes')
                fixture_lines = (Get-BenchRecordField $record 'fixture_lines')
                location = $location
                status = $status
                boundary = [string](Get-BenchRecordField $record 'boundary')
                notes = [string](Get-BenchRecordField $record 'notes')
                metrics = $metricsRaw
            })
        }
    }
    $summaryGroups = [ordered]@{}
    foreach ($key in ($groups.Keys | Sort-Object)) {
        $entry = $groups[$key]
        $metricsSummary = [ordered]@{}
        foreach ($metricName in ($entry.values.Keys | Sort-Object)) {
            $values = $entry.values[$metricName].ToArray()
            $sorted = @($values | Sort-Object)
            $stableP95 = ($values.Count -ge $script:BenchStableP95MinSamples)
            $metricsSummary[$metricName] = [ordered]@{
                n = $values.Count
                min = [Math]::Round($sorted[0], 3)
                p50 = [Math]::Round((Get-BenchPercentile $values 0.50), 3)
                p95 = [Math]::Round((Get-BenchPercentile $values 0.95), 3)
                p99 = [Math]::Round((Get-BenchPercentile $values 0.99), 3)
                max = [Math]::Round($sorted[$sorted.Count - 1], 3)
                mean = [Math]::Round((($values | Measure-Object -Average).Average), 3)
                p95_stable = $stableP95
                p95_note = if ($stableP95) { 'stable: n>=10' } else { 'descriptive only: n<10; n=1 p95=max must not be reported as a stable P95' }
            }
        }
        $summaryGroups[$key] = [ordered]@{
            total_records = $entry.total
            sample_count = $entry.total
            ok = $entry.ok
            meta = $entry.meta
            invalid = $entry.invalid
            failed_or_unavailable = $entry.invalid
            timeout = $entry.timeout
            failed = $entry.failed
            error = $entry.error
            other = $entry.other
            ok_with_numeric_metrics = $entry.okWithNumericMetrics
            metrics = $metricsSummary
        }
    }
    $summary = [ordered]@{ schema_version = 2 }
    foreach ($key in $Metadata.Keys) { $summary[$key] = $Metadata[$key] }
    $summary['percentile_method'] = 'nearest-rank ceil(p*n)-1'
    $summary['metric_sample_policy'] = 'ok_only; meta, timeout, failed, error, and other statuses are excluded from latency percentiles'
    $summary['p95_stable_min_samples'] = $script:BenchStableP95MinSamples
    $summary['p95_policy'] = 'p50/p95/p99 remain descriptive actual-n values; stable P95 target conclusions require n>=10 (p95_stable=true); n=1 p95=max is not a stable P95'
    $summary['records_total'] = $considered
    $summary['status_counts'] = $statusCounts
    $summary['groups'] = $summaryGroups
    $summary['invalid_sample_count'] = $invalidSamples.Count
    $summary['invalid_samples'] = $invalidSamples.ToArray()
    return $summary
}

function Assert-BenchSummaryConsistency {
    param([Parameter(Mandatory = $true)]$Summary)
    # Fail fast if group counts drift from raw sample counts or a metric n exceeds
    # the number of successful ok records in its group. Works for both the in-memory
    # ordered-dictionary summary and JSON-deserialized summaries.
    $totalRecords = 0
    $invalidTotal = 0
    $groupCounts = @{ ok = 0; meta = 0; invalid = 0; timeout = 0; failed = 0; error = 0; other = 0 }
    $groups = Get-BenchRecordField $Summary 'groups'
    $statusCounts = Get-BenchRecordField $Summary 'status_counts'
    $invalidSamples = @(Get-BenchRecordField $Summary 'invalid_samples')
    if ($null -eq $groups -or $null -eq $statusCounts) { throw 'Summary missing groups or status_counts' }
    $groupNames = @(Get-BenchObjectNames -Object $groups)
    foreach ($name in $groupNames) {
        $group = Get-BenchRecordField $groups $name
        $sum = [int]$group.ok + [int]$group.meta + [int]$group.invalid
        if ([int]$group.total_records -ne $sum -or [int]$group.sample_count -ne $sum) {
            throw "Summary group count mismatch for '$name'"
        }
        if ([int]$group.invalid -ne ([int]$group.timeout + [int]$group.failed + [int]$group.error + [int]$group.other)) {
            throw "Summary invalid breakdown mismatch for '$name'"
        }
        if ([int]$group.ok_with_numeric_metrics -gt [int]$group.ok) {
            throw "Summary ok_with_numeric_metrics exceeds ok for '$name'"
        }
        $metrics = Get-BenchRecordField $group 'metrics'
        if ($null -ne $metrics) {
            $metricNames = @(Get-BenchObjectNames -Object $metrics)
            foreach ($metricName in $metricNames) {
                $metric = Get-BenchRecordField $metrics $metricName
                if ([int]$metric.n -le 0 -or [int]$metric.n -gt [int]$group.ok) {
                    throw "Summary metric sample count is invalid for '$name/$metricName': n=$($metric.n), ok=$($group.ok)"
                }
            }
        }
        $totalRecords += [int]$group.total_records
        $invalidTotal += [int]$group.invalid
        $groupCounts.ok += [int]$group.ok
        $groupCounts.meta += [int]$group.meta
        $groupCounts.invalid += [int]$group.invalid
        $groupCounts.timeout += [int]$group.timeout
        $groupCounts.failed += [int]$group.failed
        $groupCounts.error += [int]$group.error
        $groupCounts.other += [int]$group.other
    }
    if ($totalRecords -ne [int](Get-BenchRecordField $Summary 'records_total')) {
        throw "Summary records_total mismatch: groups=$totalRecords total=$(Get-BenchRecordField $Summary 'records_total')"
    }
    if ($invalidTotal -ne [int](Get-BenchRecordField $Summary 'invalid_sample_count') -or $invalidTotal -ne $invalidSamples.Count) {
        throw 'Summary invalid sample count mismatch'
    }
    foreach ($key in $groupCounts.Keys) {
        if ([int]$groupCounts[$key] -ne [int](Get-BenchRecordField $statusCounts $key)) {
            throw "Summary status count mismatch for status '$key'"
        }
    }
    if (([int](Get-BenchRecordField $statusCounts 'ok') + [int](Get-BenchRecordField $statusCounts 'meta') + [int](Get-BenchRecordField $statusCounts 'invalid')) -ne [int](Get-BenchRecordField $Summary 'records_total')) {
        throw 'Summary status totals do not add up to records_total'
    }
    return $true
}

function Close-BenchRemainingProfiles {
    param(
        [Parameter(Mandatory = $true)][hashtable]$State,
        [switch]$Keep
    )
    # Safety net for unexpected aborts: release every still-active owned profile
    # exactly once, continue attempting the rest, then surface all cleanup errors.
    $paths = @($State.Owned.Keys | Where-Object { [string]$State.Owned[$_].Status -eq 'owned' } | Sort-Object)
    $errors = [Collections.Generic.List[Exception]]::new()
    foreach ($path in $paths) {
        try {
            $null = Release-BenchOwnedProfile -State $State -Path $path -Keep:$Keep
        }
        catch {
            $errors.Add($_.Exception)
        }
    }
    if ($errors.Count -gt 0) {
        throw [AggregateException]::new("Failed to release $($errors.Count) owned benchmark profile(s)", $errors)
    }
}

function Write-BenchSummaryFiles {
    param(
        [Parameter(Mandatory = $true)]$Summary,
        [Parameter(Mandatory = $true)][string]$SummaryPath,
        [string]$InvalidSamplesPath = ''
    )
    # Summary and standalone invalid-samples report are written together with
    # scripts writing atomically per file; raw-samples.jsonl is never modified.
    $null = Assert-BenchSummaryConsistency -Summary $Summary
    $utf8 = [Text.UTF8Encoding]::new($false)
    [IO.File]::WriteAllText($SummaryPath, ($Summary | ConvertTo-Json -Depth 14), $utf8)
    if (-not [string]::IsNullOrWhiteSpace($InvalidSamplesPath)) {
        $invalid = [ordered]@{
            schema_version = 1
            generated_at_utc = [DateTime]::UtcNow.ToString('o')
            count = [int]$Summary.invalid_sample_count
            invalid_samples = $Summary.invalid_samples
        }
        [IO.File]::WriteAllText($InvalidSamplesPath, ($invalid | ConvertTo-Json -Depth 14), $utf8)
    }
}
