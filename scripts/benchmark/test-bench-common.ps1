# @author kongweiguang

# Isolated, non-desktop self-test for benchmark safety and summary helpers.
# Uses only a temporary sandbox and in-memory records; never starts GMark,
# never invokes cargo, and never touches the real baseline binary or raw data.

[CmdletBinding()]
param()

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'GMarkBenchCommon.ps1')

$script:CheckCount = 0
$script:Failures = [Collections.Generic.List[string]]::new()

function Assert-TestCondition {
    param([bool]$Condition, [string]$Message)
    # Count every assertion so the final output proves how much was exercised.
    $script:CheckCount++
    if (-not $Condition) {
        $script:Failures.Add($Message)
        throw "SELF-TEST FAILED: $Message"
    }
}

function Assert-TestThrows {
    param([scriptblock]$Action, [string]$Message)
    # Require a real exception; a silent success is a test failure.
    $script:CheckCount++
    $threw = $false
    try { & $Action | Out-Null }
    catch { $threw = $true }
    if (-not $threw) {
        $script:Failures.Add($Message)
        throw "SELF-TEST FAILED (expected throw): $Message"
    }
}

function New-TestStaleUnixSocket {
    param(
        [Parameter(Mandatory = $true)][string]$SocketPath,
        [Parameter(Mandatory = $true)][string]$ScratchDir
    )
    # Bind a real AF_UNIX socket in a short-lived child process and terminate it
    # without closing the socket, reproducing the stale socket file left by a
    # killed GMark process without starting any desktop or touching user files.
    $socketDir = Split-Path -Parent $SocketPath
    New-Item -ItemType Directory -Force -Path $socketDir,$ScratchDir -ErrorAction Stop | Out-Null
    $helper = Join-Path $ScratchDir 'hold-socket.ps1'
    $helperText = @'
param([string]$SocketPath, [string]$ReadyPath)
$ErrorActionPreference = 'Stop'
$sock = [System.Net.Sockets.Socket]::new(
    [System.Net.Sockets.AddressFamily]::Unix,
    [System.Net.Sockets.SocketType]::Stream,
    [System.Net.Sockets.ProtocolType]::Unspecified)
$sock.Bind([System.Net.Sockets.UnixDomainSocketEndPoint]::new($SocketPath))
[IO.File]::WriteAllText($ReadyPath, 'bound')
Start-Sleep -Seconds 30
'@
    [IO.File]::WriteAllText($helper, $helperText, [Text.UTF8Encoding]::new($false))
    $ready = Join-Path $ScratchDir ('ready-' + [Guid]::NewGuid().ToString('N').Substring(0, 8) + '.txt')
    $pwshPath = (Get-Process -Id $PID).Path
    $psi = [Diagnostics.ProcessStartInfo]::new()
    $psi.FileName = $pwshPath
    $psi.Arguments = '-NoProfile -NonInteractive -File "' + $helper + '" "' + $SocketPath + '" "' + $ready + '"'
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $proc = $null
    try {
        $proc = [Diagnostics.Process]::Start($psi)
        if ($null -eq $proc) { throw 'failed to start socket holder child process' }
        $deadline = [DateTime]::UtcNow.AddSeconds(10)
        while ([DateTime]::UtcNow -lt $deadline -and -not (Test-Path -LiteralPath $ready -PathType Leaf)) {
            if ($proc.HasExited) { throw 'socket holder exited before binding' }
            Start-Sleep -Milliseconds 50
        }
        if (-not (Test-Path -LiteralPath $ready -PathType Leaf)) { throw 'timed out waiting for AF_UNIX bind' }
        if (-not $proc.HasExited) { $proc.Kill() }
        $null = $proc.WaitForExit(5000)
    }
    finally {
        if ($null -ne $proc) { $proc.Dispose() }
    }
    if (-not (Test-Path -LiteralPath $SocketPath -PathType Leaf)) {
        throw "AF_UNIX socket artifact was not left after child termination: $SocketPath"
    }
}

function Remove-TestSandbox {
    param([string]$Sandbox)
    # The test owns this unique sandbox under the system temp directory; verify
    # it before recursive cleanup and never follow junctions/symlinks.
    $temp = Get-BenchPathRoot -Path ([IO.Path]::GetTempPath())
    $full = Get-BenchPathRoot -Path $Sandbox
    if (-not (Test-BenchPathWithin -Path $full -Root $temp)) {
        throw "Refusing test sandbox outside temp: $full"
    }
    if (Test-Path -LiteralPath $full) {
        Assert-BenchNoReparseAncestry -Path $full -TempRoot $temp
        Assert-BenchTreeHasNoReparse -Path $full
        Remove-Item -LiteralPath $full -Recurse -Force -ErrorAction Stop
        if (Test-Path -LiteralPath $full) { throw "Test sandbox still exists: $full" }
    }
}

$tempRoot = Get-BenchPathRoot -Path ([IO.Path]::GetTempPath())
$sandbox = Join-Path $tempRoot ("gmst-" + [Guid]::NewGuid().ToString('N').Substring(0, 6))
New-Item -ItemType Directory -Path $sandbox -ErrorAction Stop | Out-Null
$profileRoot = Join-Path $sandbox 'p'
$state = $null
try {
    $state = New-BenchProfileState -ProfileRoot $profileRoot -SystemTempRoot $tempRoot
    # 1. Fresh profile creation is unique, exclusive, short enough for AF_UNIX,
    # and registered as owned by this run.
    $profiles = [Collections.Generic.List[string]]::new()
    for ($i = 0; $i -lt 8; $i++) { $profiles.Add((New-BenchOwnedProfile -State $state)) }
    Assert-TestCondition (($profiles | Select-Object -Unique).Count -eq 8) 'generated profiles must be unique'
    foreach ($profile in $profiles) {
        Assert-TestCondition (Test-Path -LiteralPath $profile -PathType Container) "profile missing: $profile"
        Assert-TestCondition (Test-BenchPathWithin -Path $profile -Root $profileRoot) "profile escaped root: $profile"
        $socketExample = Join-Path $profile 'tmp\gmi-0123456789abcdef01234567.sock'
        Assert-TestCondition ($socketExample.Length -le 107) "socket path too long: $($socketExample.Length)"
        Assert-TestCondition ($state.Owned.ContainsKey((Get-BenchPathRoot -Path $profile))) "profile not registered: $profile"
    }

    # 2. Valid release removes exactly the owned non-empty tree and updates
    # lifecycle state.
    $owned = $profiles[0]
    $nestedDir = Join-Path $owned 'nested\deep'
    New-Item -ItemType Directory -Path $nestedDir -ErrorAction Stop | Out-Null
    [IO.File]::WriteAllText((Join-Path $nestedDir 'payload.txt'), 'nested-payload')
    $beforeExists = Test-Path -LiteralPath $owned
    $released = Release-BenchOwnedProfile -State $state -Path $owned
    Assert-TestCondition ($beforeExists -and $released.Removed -and -not $released.Kept) 'release should report removal'
    Assert-TestCondition (-not (Test-Path -LiteralPath $owned)) 'released profile must be gone'
    Assert-TestCondition (-not $state.Owned.ContainsKey((Get-BenchPathRoot -Path $owned))) 'released profile must leave ownership map'
    Assert-TestThrows { Release-BenchOwnedProfile -State $state -Path $owned } 'double release must be rejected'

    # 3. Unowned paths, root itself, invalid names, and paths outside the temp
    # profile root must be rejected without deleting anything.
    $unowned = Join-Path $profileRoot '0123456789ab'
    New-Item -ItemType Directory -Path $unowned -ErrorAction Stop | Out-Null
    $unownedMarker = Join-Path $unowned 'keep.txt'
    [IO.File]::WriteAllText($unownedMarker, 'keep')
    Assert-TestThrows { Release-BenchOwnedProfile -State $state -Path $unowned } 'unowned profile must be rejected'
    Assert-TestCondition (Test-Path -LiteralPath $unownedMarker) 'unowned target must remain untouched'
    Remove-Item -LiteralPath $unowned -Recurse -Force -ErrorAction Stop

    $outside = Join-Path $sandbox 'outside'
    New-Item -ItemType Directory -Path $outside -ErrorAction Stop | Out-Null
    $outsideMarker = Join-Path $outside 'keep.txt'
    [IO.File]::WriteAllText($outsideMarker, 'keep')
    Assert-TestThrows { Release-BenchOwnedProfile -State $state -Path $outside } 'outside path must be rejected'
    Assert-TestThrows { Release-BenchOwnedProfile -State $state -Path $profileRoot } 'profile root itself must be rejected'
    Assert-TestThrows { Release-BenchOwnedProfile -State $state -Path '' } 'empty path must be rejected'
    Assert-TestThrows { Release-BenchOwnedProfile -State $state -Path (Join-Path $profileRoot 'not-a-profile') } 'invalid profile name must be rejected'
    Assert-TestCondition (Test-Path -LiteralPath $outsideMarker) 'outside target must remain untouched'

    # 4. Junctions at the owned target and as descendants must be rejected
    # before recursive deletion; external targets stay intact.
    $reparseProfile = New-BenchOwnedProfile -State $state
    [IO.Directory]::Delete($reparseProfile)
    New-Item -ItemType Junction -Path $reparseProfile -Target $outside -ErrorAction Stop | Out-Null
    Assert-TestThrows { Release-BenchOwnedProfile -State $state -Path $reparseProfile } 'reparse target must be rejected'
    Assert-TestCondition (Test-Path -LiteralPath $outsideMarker) 'junction target must remain untouched'
    [IO.Directory]::Delete($reparseProfile)

    $childReparseProfile = New-BenchOwnedProfile -State $state
    $childLink = Join-Path $childReparseProfile 'child-link'
    New-Item -ItemType Junction -Path $childLink -Target $outside -ErrorAction Stop | Out-Null
    Assert-TestThrows { Release-BenchOwnedProfile -State $state -Path $childReparseProfile } 'descendant reparse point must be rejected'
    Assert-TestCondition (Test-Path -LiteralPath $outsideMarker) 'descendant junction target must remain untouched'
    [IO.Directory]::Delete($childLink)
    $removedChild = Release-BenchOwnedProfile -State $state -Path $childReparseProfile
    Assert-TestCondition $removedChild.Removed 'profile should release after descendant junction is removed'

    # 4b. Exact IO_REPARSE_TAG_AF_UNIX detection: a real stale Windows AF_UNIX
    # socket with an arbitrary non-gmi filename must be accepted and removed,
    # while junction/symlink tags and a directory junction using a socket-like
    # filename stay rejected. This proves the decision uses the reparse tag,
    # not a filename allowlist.
    $socketProfile = New-BenchOwnedProfile -State $state
    $socketPath = Join-Path $socketProfile 'runtime\arbitrary-local-socket.sock'
    New-TestStaleUnixSocket -SocketPath $socketPath -ScratchDir (Join-Path $sandbox 'socket-helper')
    $socketAttrs = (Get-Item -LiteralPath $socketPath -Force).Attributes
    Assert-TestCondition (($socketAttrs -band [IO.FileAttributes]::ReparsePoint) -ne 0) 'AF_UNIX artifact must carry ReparsePoint attribute'
    $socketTag = Get-BenchReparseTag -Path $socketPath
    Assert-TestCondition ([uint32]$socketTag -eq [uint32]2147483683) "AF_UNIX reparse tag mismatch: 0x$('{0:X8}' -f $socketTag)"
    Assert-TestCondition (Test-BenchAllowedProfileReparse -Tag ([uint32]$socketTag)) 'AF_UNIX tag must be allowed inside profile'
    Assert-TestCondition (-not (Test-BenchAllowedProfileReparse -Tag ([uint32]2684354563))) 'mount-point/junction tag must stay rejected'
    Assert-TestCondition (-not (Test-BenchAllowedProfileReparse -Tag ([uint32]2684354572))) 'symlink tag must stay rejected'
    $socketReleased = Release-BenchOwnedProfile -State $state -Path $socketProfile
    Assert-TestCondition ($socketReleased.Removed -and -not (Test-Path -LiteralPath $socketPath) -and -not (Test-Path -LiteralPath $socketProfile)) 'AF_UNIX socket profile must be removed cleanly'

    $socketNameJunctionProfile = New-BenchOwnedProfile -State $state
    $fakeSocketDir = Join-Path $socketNameJunctionProfile 'runtime'
    New-Item -ItemType Directory -Path $fakeSocketDir -ErrorAction Stop | Out-Null
    $fakeSocketPath = Join-Path $fakeSocketDir 'gmi-0123456789abcdef01234567.sock'
    New-Item -ItemType Junction -Path $fakeSocketPath -Target $outside -ErrorAction Stop | Out-Null
    Assert-TestThrows { Release-BenchOwnedProfile -State $state -Path $socketNameJunctionProfile } 'junction with socket-like filename must be rejected by tag, not name'
    Assert-TestCondition (Test-Path -LiteralPath $outsideMarker) 'socket-like junction target must remain untouched'
    [IO.Directory]::Delete($fakeSocketPath)
    $removedFakeSocket = Release-BenchOwnedProfile -State $state -Path $socketNameJunctionProfile
    Assert-TestCondition $removedFakeSocket.Removed 'profile should release after socket-like junction is removed'

    # 5. Missing owned target must throw, not be silently ignored.
    $missingProfile = New-BenchOwnedProfile -State $state
    [IO.Directory]::Delete($missingProfile)
    Assert-TestThrows { Release-BenchOwnedProfile -State $state -Path $missingProfile } 'missing owned target must be rejected'

    # 6. KeepProfiles retains the directory and marks it kept; a second release
    # cannot delete it or silently treat it as active.
    $keptProfile = $profiles[1]
    $kept = Release-BenchOwnedProfile -State $state -Path $keptProfile -Keep
    Assert-TestCondition ($kept.Kept -and -not $kept.Removed) 'keep result flags'
    Assert-TestCondition (Test-Path -LiteralPath $keptProfile) 'kept profile must remain'
    Assert-TestCondition ($state.Kept.Contains((Get-BenchPathRoot -Path $keptProfile))) 'kept profile must be recorded'
    Assert-TestThrows { Release-BenchOwnedProfile -State $state -Path $keptProfile } 'kept profile cannot be released again'

    # 7. Warm-shared lifecycle: one owned profile can be validated repeatedly
    # while active, then released exactly once after all samples finish.
    $warmProfile = New-BenchOwnedProfile -State $state
    $null = Assert-BenchOwnedProfile -State $state -Path $warmProfile
    $null = Assert-BenchOwnedProfile -State $state -Path $warmProfile
    Assert-TestCondition (Test-Path -LiteralPath $warmProfile) 'warm profile must stay active during shared samples'
    $warmReleased = Release-BenchOwnedProfile -State $state -Path $warmProfile
    Assert-TestCondition ($warmReleased.Removed -and -not (Test-Path -LiteralPath $warmProfile)) 'warm profile must release once'

    # 8. Remaining-profile cleanup releases valid owned profiles and aggregates
    # cleanup errors instead of swallowing them. First prove poisoned/missing
    # entries surface an aggregate error, then drop those deliberately broken
    # test entries so the valid remaining-profile path can be checked.
    Assert-TestThrows { Close-BenchRemainingProfiles -State $state } 'remaining cleanup must surface missing target errors'
    $state.Owned.Remove((Get-BenchPathRoot -Path $reparseProfile))
    $state.Owned.Remove((Get-BenchPathRoot -Path $missingProfile))
    $activeA = New-BenchOwnedProfile -State $state
    $activeB = New-BenchOwnedProfile -State $state
    Close-BenchRemainingProfiles -State $state
    Assert-TestCondition (-not (Test-Path -LiteralPath $activeA) -and -not (Test-Path -LiteralPath $activeB)) 'remaining profiles must be released'
    $remainingAfter = @($state.Owned.Keys | Where-Object { [string]$state.Owned[$_].Status -eq 'owned' })
    Assert-TestCondition ($remainingAfter.Count -eq 0) 'no active owned profiles should remain'
    $keptRemaining = New-BenchOwnedProfile -State $state
    Close-BenchRemainingProfiles -State $state -Keep
    Assert-TestCondition (Test-Path -LiteralPath $keptRemaining -PathType Container) 'remaining KeepProfiles target must remain'
    Assert-TestCondition ($state.Kept.Contains((Get-BenchPathRoot -Path $keptRemaining))) 'remaining KeepProfiles target must be recorded'

    # 9. Per-run driver DLL paths are unique and never delete a pre-existing
    # fixed-name sentinel (no mutual deletion between parallel runs).
    $binRoot = Join-Path $sandbox 'bin'
    New-Item -ItemType Directory -Path $binRoot -ErrorAction Stop | Out-Null
    $fixedSentinel = Join-Path $binRoot 'GMarkBenchDriver.dll'
    [IO.File]::WriteAllText($fixedSentinel, 'sentinel')
    $runA = [Guid]::NewGuid().ToString('N')
    $runB = [Guid]::NewGuid().ToString('N')
    $dllA = New-BenchDriverAssemblyPath -BinRoot $binRoot -RunId $runA -SystemTempRoot $tempRoot
    $dllB = New-BenchDriverAssemblyPath -BinRoot $binRoot -RunId $runB -SystemTempRoot $tempRoot
    Assert-TestCondition ($dllA -ne $dllB) 'driver paths must be unique per run'
    Assert-TestCondition (Test-Path -LiteralPath $fixedSentinel) 'fixed DLL sentinel must not be deleted'
    Assert-TestCondition ([IO.File]::ReadAllText($fixedSentinel) -eq 'sentinel') 'fixed DLL sentinel content changed'
    Assert-TestThrows { New-BenchDriverAssemblyPath -BinRoot (Join-Path $sandbox 'bin') -RunId $runA -SystemTempRoot (Join-Path $sandbox 'narrow-root') } 'driver bin outside the validated temp root must be rejected'

    # 10. Summary aggregation excludes failed/timeout/meta metrics from success
    # percentiles, keeps invalid samples separate, and validates counts.
    $records = @(
        [ordered]@{ scenario = 'demo'; group = 'g'; status = 'ok'; location = 'a'; metrics = [ordered]@{ elapsed_ms = 10.0; rss_bytes = 100 } },
        [ordered]@{ scenario = 'demo'; group = 'g'; status = 'ok'; location = 'b'; metrics = [ordered]@{ elapsed_ms = 20.0; rss_bytes = 200 } },
        [ordered]@{ scenario = 'demo'; group = 'g'; status = 'failed'; location = 'c'; notes = 'expected failure'; metrics = [ordered]@{ elapsed_ms = 1.0; rss_bytes = 999 } },
        [ordered]@{ scenario = 'demo'; group = 'g'; status = 'timeout'; location = 'd'; notes = 'expected timeout'; metrics = [ordered]@{ elapsed_ms = 2.0 } },
        [ordered]@{ scenario = 'demo'; group = 'legacy_meta'; status = 'ok'; location = 'live_head_completed'; metrics = [ordered]@{ completed_samples = 0; requested_samples = 2 } },
        [ordered]@{ scenario = 'demo'; group = 'legacy_meta'; status = 'timeout'; location = 'live_head'; notes = 'no trace'; metrics = [ordered]@{ elapsed_ms = 999.0 } },
        [ordered]@{ scenario = 'demo'; group = 'new_meta'; status = 'meta'; location = 'live_head_completed'; metrics = [ordered]@{ completed_samples = 1; requested_samples = 1 } },
        [ordered]@{ scenario = 'warmup'; group = 'host_warmup'; status = 'ok'; metrics = [ordered]@{ warmup_done = $true } }
    )
    $summary = New-BenchSummary -Records $records -Metadata ([ordered]@{ label = 'selftest' })
    $null = Assert-BenchSummaryConsistency -Summary $summary
    Assert-TestCondition ([int]$summary.records_total -eq 7) 'warmup record must not be counted'
    $g = $summary.groups['g']
    Assert-TestCondition ([int]$g.ok -eq 2 -and [int]$g.failed -eq 1 -and [int]$g.timeout -eq 1 -and [int]$g.invalid -eq 2) 'group status counts for g'
    Assert-TestCondition ([int]$g.metrics['elapsed_ms'].n -eq 2) 'failed samples must not enter elapsed_ms n'
    Assert-TestCondition ([double]$g.metrics['elapsed_ms'].min -eq 10.0 -and [double]$g.metrics['elapsed_ms'].max -eq 20.0) 'failed latency must not affect min/max'
    Assert-TestCondition ([double]$g.metrics['elapsed_ms'].p50 -eq 10.0 -and [double]$g.metrics['elapsed_ms'].p95 -eq 20.0) 'failed latency must not affect percentiles'
    Assert-TestCondition ([double]$g.metrics['rss_bytes'].max -eq 200.0) 'failed rss must be excluded'
    $metaGroup = $summary.groups['legacy_meta']
    Assert-TestCondition ([int]$metaGroup.ok -eq 0 -and [int]$metaGroup.meta -eq 1 -and [int]$metaGroup.timeout -eq 1) 'legacy meta record must be classified as meta'
    Assert-TestCondition (-not $metaGroup.metrics.Contains('elapsed_ms')) 'timeout metric must not create a latency metric entry'
    $newMetaGroup = $summary.groups['new_meta']
    Assert-TestCondition ([int]$newMetaGroup.meta -eq 1 -and [int]$newMetaGroup.ok -eq 0 -and [int]$newMetaGroup.invalid -eq 0) 'new meta record classification'
    Assert-TestCondition ([int]$summary.invalid_sample_count -eq 3 -and @($summary.invalid_samples).Count -eq 3) 'invalid samples must be reported separately'
    Assert-TestCondition (@($summary.invalid_samples | Where-Object { $_.status -eq 'failed' }).Count -eq 1) 'failed invalid sample record kept'
    Assert-TestCondition (@($summary.invalid_samples | Where-Object { $_.status -eq 'timeout' }).Count -eq 2) 'timeout invalid sample records kept'

    $summaryPath = Join-Path $sandbox 'summary.json'
    $invalidPath = Join-Path $sandbox 'invalid-samples.json'
    Write-BenchSummaryFiles -Summary $summary -SummaryPath $summaryPath -InvalidSamplesPath $invalidPath
    $parsedSummary = Get-Content -LiteralPath $summaryPath -Raw | ConvertFrom-Json
    $parsedInvalid = Get-Content -LiteralPath $invalidPath -Raw | ConvertFrom-Json
    Assert-TestCondition ([int]$parsedSummary.groups.g.metrics.elapsed_ms.n -eq 2) 'written summary valid n mismatch'
    Assert-TestCondition ([int]$parsedInvalid.count -eq 3 -and @($parsedInvalid.invalid_samples).Count -eq 3) 'invalid-samples file count mismatch'
    Assert-TestCondition (Assert-BenchSummaryConsistency -Summary $parsedSummary) 'JSON-deserialized summary must remain consistent'
    Assert-TestCondition ([int]$summary.p95_stable_min_samples -eq 10) 'P95 stability threshold must be 10 samples'
    Assert-TestCondition (-not [bool]$g.metrics['elapsed_ms'].p95_stable) 'n=2 P95 must be marked descriptive, not stable'
    Assert-TestCondition ([double]$g.metrics['elapsed_ms'].p95 -eq 20.0) 'legacy descriptive P95 numeric value stays backward-compatible'

    $singleSummary = New-BenchSummary -Records @(
        [ordered]@{ scenario = 'demo'; group = 'single'; status = 'ok'; metrics = [ordered]@{ elapsed_ms = 42.0; typing_phase = 'first' } }
    )
    $singleMetric = $singleSummary.groups['single'].metrics['elapsed_ms']
    Assert-TestCondition ([int]$singleMetric.n -eq 1 -and [double]$singleMetric.p95 -eq 42.0) 'n=1 descriptive P95 stays readable for old data'
    Assert-TestCondition (-not [bool]$singleMetric.p95_stable) 'n=1 P95 must never be marked stable'
    Assert-TestCondition ([string]$singleMetric.p95_note -like '*n=1 p95=max*') 'n=1 P95 note must explain misuse boundary'
    $stableRecords = @(1..10 | ForEach-Object {
        [ordered]@{ scenario = 'demo'; group = 'stable'; status = 'ok'; metrics = [ordered]@{ elapsed_ms = [double]$_; typing_phase = if ($_ -eq 1) { 'first' } else { 'steady' } } }
    })
    $stableSummary = New-BenchSummary -Records $stableRecords
    Assert-TestCondition ([bool]$stableSummary.groups['stable'].metrics['elapsed_ms'].p95_stable) 'n=10 P95 must be marked stable'
    Assert-TestCondition (-not $stableSummary.groups['stable'].metrics.Contains('typing_phase')) 'non-numeric typing_phase must stay raw-only, not a metric'

    $corrupt = $summary | ConvertTo-Json -Depth 14 | ConvertFrom-Json
    $corrupt.groups.g.metrics.elapsed_ms.n = 3
    Assert-TestThrows { Assert-BenchSummaryConsistency -Summary $corrupt } 'summary count guard must reject n > ok'
}
finally {
    # Clean any remaining valid test profiles first, then remove the sandbox.
    if ($null -ne $state) {
        $remaining = @($state.Owned.Keys | Where-Object { [string]$state.Owned[$_].Status -eq 'owned' })
        foreach ($path in $remaining) {
            if ((Test-Path -LiteralPath $path -PathType Container) -and
                ((Get-Item -LiteralPath $path -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) -eq 0) {
                Release-BenchOwnedProfile -State $state -Path $path | Out-Null
            }
        }
    }
    if (Test-Path -LiteralPath $sandbox) { Remove-TestSandbox -Sandbox $sandbox }
}

if ($script:Failures.Count -gt 0) {
    Write-Output "SELF-TEST FAILED: $($script:Failures.Count) failure(s)"
    exit 1
}
Write-Output "SELF-TEST PASS: $($script:CheckCount) checks"
