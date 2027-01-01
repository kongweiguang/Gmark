# @author kongweiguang
# Unified, repeatable GMark editor interaction benchmark.
# It launches the real Release executable only on a private Windows desktop with
# isolated GMARK_UI_CHECK_ROOT/TEMP data, posts Win32 input messages without
# using SendInput or the clipboard, and writes raw samples + a content-free summary.

[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$Executable,
    [string]$OutputDirectory,
    [string]$FixtureDirectory,
    [string]$Label = 'run',
    [int]$StartupSamples = 10,
    [int]$OpenSamples = 3,
    [int]$TypingSamples = 10,
    [int]$LargeDocTypingSamples = 0,
    [int]$PlainTypingSamples = 11,
    [int]$TypingTimeoutMs = 12000,
    [string[]]$TypingLocations = @('head','mid','end'),
    [int]$ModeSwitchSamples = 5,
    [int]$ScrollSamples = 3,
    [string[]]$Only = @('all'),
    [string[]]$FixtureFilter = @(),
    [switch]$GenerateFixtures,
    [switch]$IncludeGigabyte,
    [switch]$KeepProfiles
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
# Accept both PowerShell array binding and a single comma-separated CLI string.
$Only = @($Only | ForEach-Object { $_ -split ',' } | ForEach-Object { $_.Trim() } | Where-Object { $_ })
$FixtureFilter = @($FixtureFilter | ForEach-Object { $_ -split ',' } | ForEach-Object { $_.Trim() } | Where-Object { $_ })
$TypingLocations = @($TypingLocations | ForEach-Object { $_ -split ',' } | ForEach-Object { $_.Trim().ToLowerInvariant() } | Where-Object { $_ })

$validScenarios = @('all','startup','open','typing','modes','scroll','ime','drag','resize_split','paged','tabs','multipane','reclaim','typing_plain','proof_plain')
$unknownScenarios = @($Only | Where-Object { $validScenarios -notcontains $_ })
if ($unknownScenarios.Count -gt 0) { throw "Unknown -Only scenario(s): $($unknownScenarios -join ', ')" }
$unknownLocations = @($TypingLocations | Where-Object { @('head','mid','end') -notcontains $_ })
if ($unknownLocations.Count -gt 0) { throw "Unknown -TypingLocations value(s): $($unknownLocations -join ', ')" }
if ($StartupSamples -lt 1 -or $OpenSamples -lt 1 -or $TypingSamples -lt 1 -or
    $PlainTypingSamples -lt 1 -or $ModeSwitchSamples -lt 1 -or $ScrollSamples -lt 1 -or $TypingTimeoutMs -lt 1 -or
    $LargeDocTypingSamples -lt 0) {
    throw 'Sample counts and -TypingTimeoutMs must be positive integers (LargeDocTypingSamples may be 0 for original adaptive count)'
}

$script:RepoRoot = Split-Path -Parent $PSScriptRoot
$script:DriverSource = Join-Path $PSScriptRoot 'benchmark\GMarkBenchDriver.cs'
$script:Generator = Join-Path $PSScriptRoot 'benchmark\generate_editor_fixtures.py'
$script:BenchRoot = Join-Path ([IO.Path]::GetTempPath()) 'gm-165956\bench'
. (Join-Path $PSScriptRoot 'benchmark\GMarkBenchCommon.ps1')
if ([string]::IsNullOrWhiteSpace($FixtureDirectory)) {
    $FixtureDirectory = Join-Path $script:BenchRoot 'fixtures'
}
$FixtureDirectory = [IO.Path]::GetFullPath($FixtureDirectory)
if ([string]::IsNullOrWhiteSpace($OutputDirectory)) {
    $OutputDirectory = Join-Path $script:BenchRoot `
        ("runs\{0}-{1}" -f $Label, [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssfff'))
}
$OutputDirectory = [IO.Path]::GetFullPath($OutputDirectory)
$Executable = [IO.Path]::GetFullPath($Executable)
if (-not (Test-Path -LiteralPath $Executable -PathType Leaf)) {
    throw "Executable not found: $Executable"
}
if (Test-Path -LiteralPath $OutputDirectory) {
    if (-not (Test-Path -LiteralPath $OutputDirectory -PathType Container)) {
        throw "OutputDirectory is not a directory: $OutputDirectory"
    }
    $outputItem = Get-Item -LiteralPath $OutputDirectory -Force -ErrorAction Stop
    if (($outputItem.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
        throw "Refusing symlink/junction output directory: $OutputDirectory"
    }
    $existingOutputEntries = @(Get-ChildItem -LiteralPath $OutputDirectory -Force -ErrorAction Stop)
    if ($existingOutputEntries.Count -gt 0) {
        throw "Refusing to reuse non-empty benchmark output directory: $OutputDirectory"
    }
}
else {
    New-Item -ItemType Directory -Path $OutputDirectory -ErrorAction Stop | Out-Null
}
$script:RunId = [Guid]::NewGuid().ToString('N')
$script:ProfileState = New-BenchProfileState -ProfileRoot (Join-Path $script:BenchRoot 'p') -SystemTempRoot ([IO.Path]::GetTempPath()) -RunId $script:RunId
$script:LogDirectory = Join-Path $OutputDirectory 'logs'
$script:ScreenshotDirectory = Join-Path $OutputDirectory 'screens'
New-Item -ItemType Directory -Path $script:LogDirectory -ErrorAction Stop | Out-Null
New-Item -ItemType Directory -Path $script:ScreenshotDirectory -ErrorAction Stop | Out-Null
$script:RawPath = Join-Path $OutputDirectory 'raw-samples.jsonl'
$script:RawWriter = [IO.StreamWriter]::new($script:RawPath, $false, [Text.UTF8Encoding]::new($false))
$script:RawWriter.AutoFlush = $true
$script:Samples = [Collections.Generic.List[object]]::new()
$script:Sequence = 0

function Add-BenchSample {
    param(
        [Parameter(Mandatory = $true)][string]$Scenario,
        [Parameter(Mandatory = $true)][string]$Group,
        [hashtable]$Metrics = @{},
        [string]$Fixture = '',
        [long]$FixtureBytes = 0,
        [long]$FixtureLines = 0,
        [string]$Location = '',
        [string]$Boundary = '',
        [string]$Status = 'ok',
        [string]$Notes = ''
    )
    # Every sample is emitted unbuffered so an interrupted run still preserves
    # the completed observations and their exact boundaries.
    $script:Sequence++
    $record = [ordered]@{
        schema_version = 1
        sequence = $script:Sequence
        scenario = $Scenario
        group = $Group
        fixture = $Fixture
        fixture_bytes = $FixtureBytes
        fixture_lines = $FixtureLines
        location = $Location
        status = $Status
        boundary = $Boundary
        notes = $Notes
        metrics = $Metrics
    }
    $json = $record | ConvertTo-Json -Compress -Depth 8
    $script:RawWriter.WriteLine($json)
    $script:Samples.Add($record)
}

function Get-NewProfile {
    # AF_UNIX IPC sockets require a short runtime path, so profiles live directly
    # under bench\p\<12 hex>. Creation is exclusive (no -Force), registered to
    # this run, and validated by the shared ownership helpers.
    return New-BenchOwnedProfile -State $script:ProfileState
}

function Close-BenchProfile {
    param([Parameter(Mandatory = $true)][string]$Path)
    # Central cleanup entry: KeepProfiles retains an owned profile; otherwise the
    # shared helper validates containment, ownership, and reparse points before
    # recursive removal. Cleanup errors are intentionally allowed to propagate.
    return Release-BenchOwnedProfile -State $script:ProfileState -Path $Path -Keep:$KeepProfiles
}

function Read-FixtureManifest {
    $manifestPath = Join-Path $FixtureDirectory 'manifest.json'
    if (-not (Test-Path -LiteralPath $manifestPath -PathType Leaf)) { return $null }
    return Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json
}

function Get-FixtureMap {
    $manifest = Read-FixtureManifest
    if ($null -eq $manifest) { throw 'Fixture manifest missing; run with -GenerateFixtures' }
    $map = @{}
    foreach ($fixture in $manifest.fixtures) { $map[$fixture.name] = $fixture }
    return $map
}

function Get-UiaNamesFast {
    param([IntPtr]$Hwnd)
    try {
        $root = [Windows.Automation.AutomationElement]::FromHandle($Hwnd)
        if ($null -eq $root) { return @() }
        $all = $root.FindAll(
            [Windows.Automation.TreeScope]::Descendants,
            [Windows.Automation.Condition]::TrueCondition
        )
        $names = [Collections.Generic.List[string]]::new()
        for ($i = 0; $i -lt $all.Count; $i++) {
            $names.Add([string]$all.Item($i).Current.Name)
        }
        return $names.ToArray()
    }
    catch {
        return @()
    }
}

function Find-UiaElement {
    param([IntPtr]$Hwnd, [string]$Name)
    try {
        $root = [Windows.Automation.AutomationElement]::FromHandle($Hwnd)
        if ($null -eq $root) { return $null }
        $condition = [Windows.Automation.PropertyCondition]::new(
            [Windows.Automation.AutomationElement]::NameProperty,
            $Name
        )
        return $root.FindFirst([Windows.Automation.TreeScope]::Descendants, $condition)
    }
    catch {
        return $null
    }
}

function Find-UiaElementsByName {
    param([IntPtr]$Hwnd, [string]$Name)
    $items = [Collections.Generic.List[object]]::new()
    try {
        $root = [Windows.Automation.AutomationElement]::FromHandle($Hwnd)
        if ($null -eq $root) { return @() }
        $condition = [Windows.Automation.PropertyCondition]::new(
            [Windows.Automation.AutomationElement]::NameProperty,
            $Name
        )
        $all = $root.FindAll([Windows.Automation.TreeScope]::Descendants, $condition)
        for ($i = 0; $i -lt $all.Count; $i++) { $items.Add($all.Item($i)) }
    }
    catch {
    }
    return $items.ToArray()
}

function Get-UiaValue {
    param($Element)
    if ($null -eq $Element) { return $null }
    try {
        $pattern = $Element.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern)
        return ([Windows.Automation.ValuePattern]$pattern).Current.Value
    }
    catch {
        return $null
    }
}

function Invoke-UiaButton {
    param($Element)
    if ($null -eq $Element) { return $false }
    try {
        $pattern = $Element.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern)
        ([Windows.Automation.InvokePattern]$pattern).Invoke()
        return $true
    }
    catch {
        return $false
    }
}

function Get-DocumentStatus {
    param([IntPtr]$Hwnd)
    $element = Find-UiaElement -Hwnd $Hwnd -Name 'Document status'
    $value = Get-UiaValue -Element $element
    if ($null -eq $value) { return '' }
    return [string]$value
}

function Get-UiaCaretLine {
    param([GMarkBench.DesktopSession]$Session)
    # Optional reading-position aid; AccessKit currently does not expose the
    # status-bar caret text, so proof_plain target-line marker readback remains
    # authoritative when this returns $null.
    $window = $Session.SelectMainWindow()
    if ($null -eq $window) { return $null }
    try {
        $root = [Windows.Automation.AutomationElement]::FromHandle($window.Hwnd)
        $all = $root.FindAll([Windows.Automation.TreeScope]::Descendants, [Windows.Automation.Condition]::TrueCondition)
        for ($i = 0; $i -lt $all.Count; $i++) {
            $element = $all.Item($i)
            $texts = @([string]$element.Current.Name)
            try {
                $pattern = $element.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern)
                $value = ([Windows.Automation.ValuePattern]$pattern).Current.Value
                if ($null -ne $value) { $texts += [string]$value }
            }
            catch { }
            foreach ($text in $texts) {
                if ($text -match '(?:行|Ln)\s*(\d+)(?:,\s*(?:列|Col)\s*(\d+))?') {
                    $lineNumber = [int]$Matches[1]
                    $columnNumber = if ($Matches.Length -gt 2 -and $Matches[2] -ne '') { [int]$Matches[2] } else { $null }
                    return @{ line = $lineNumber; column = $columnNumber; text = $text }
                }
            }
        }
    }
    catch { }
    return $null
}

function Get-PlainTargetSpec {
    param([string]$Name, $FixtureEntry = $null)
    # 1-based target lines match internal_performance_probe_tests.rs ordinary
    # prose fixtures; prefer manifest fields when a generated manifest has them.
    $targets = if ($Name -eq 'plain-1k-lines.md') { @(1, 501, 999) }
        elseif ($Name -eq 'plain-100k-lines.md') { @(1, 50001, 99999) }
        else { $null }
    if ($null -eq $targets) { return $null }
    if ($null -ne $FixtureEntry) {
        $manifestTargets = @(Get-BenchRecordField -Record $FixtureEntry -Name 'target_lines_one_based')
        if ($manifestTargets.Count -eq 3) { $targets = @([int]$manifestTargets[0], [int]$manifestTargets[1], [int]$manifestTargets[2]) }
    }
    return @{ name = $Name; targets = @{ head = $targets[0]; mid = $targets[1]; end = $targets[2] } }
}

function Focus-PlainTargetLine {
    param(
        [GMarkBench.DesktopSession]$Session,
        [int]$TargetLine,
        [string]$Location,
        [int]$TimeoutMs = 20000
    )
    # PERF13 calibration: in plain prose GoToLine puts head/mid near the top of
    # the viewport and end near the bottom; click the calibrated visible row and
    # let proof_plain's saved target-line marker prove the exact source line.
    $jumped = Invoke-GoToLine -Session $Session -Line $TargetLine -TimeoutMs $TimeoutMs -PostEnterWaitMs 3000
    if (-not $jumped) {
        return @{ ok = $false; jumped = $false; verified = $false; reason = "Go to line $TargetLine did not complete"; observed = $null; clicks = 0; fraction = $null }
    }
    Start-Sleep -Milliseconds 300
    $window = $Session.SelectMainWindow()
    if ($null -eq $window) {
        return @{ ok = $false; jumped = $true; verified = $false; reason = 'window unavailable after GoToLine'; observed = $null; clicks = 0; fraction = $null }
    }
    $fraction = if ($Location -eq 'end') { 0.93 } else { 0.17 }
    [void]$Session.PostClick([int]($window.ClientWidth * 0.25), [int]($window.ClientHeight * $fraction), $true)
    Start-Sleep -Milliseconds 350
    $caret = Get-UiaCaretLine -Session $Session
    $verified = ($null -ne $caret -and $caret.line -eq $TargetLine)
    $ok = ($null -eq $caret) -or $verified
    $reason = if ($null -eq $caret) { 'UIA caret unavailable; proof_plain target-line marker readback is authoritative' }
        elseif ($verified) { '' }
        else { "caret line $($caret.line) did not match target $TargetLine" }
    return @{ ok = $ok; jumped = $true; verified = $verified; reason = $reason; observed = $caret; clicks = 1; fraction = $fraction }
}

function Invoke-UiaElementAction {
    param([GMarkBench.DesktopSession]$Session, $Element)
    # Prefer AccessKit InvokePattern; fall back to clicking the element's
    # bounding-rectangle center converted to client coordinates.
    if ($null -eq $Element) { return $false }
    if (Invoke-UiaButton -Element $Element) { return $true }
    try {
        $rect = $Element.Current.BoundingRectangle
        $window = $Session.SelectMainWindow()
        if ($null -ne $window -and -not $rect.IsEmpty -and $rect.Width -gt 0 -and $rect.Height -gt 0) {
            $x = [int][Math]::Round(($rect.Left + $rect.Width / 2) - $window.ClientScreenX)
            $y = [int][Math]::Round(($rect.Top + $rect.Height / 2) - $window.ClientScreenY)
            if ($x -ge 0 -and $y -ge 0 -and $x -lt $window.ClientWidth -and $y -lt $window.ClientHeight) {
                [void]$Session.PostClick($x, $y, $true)
                return $true
            }
        }
    }
    catch { }
    return $false
}

function Invoke-SplitRightMenuAttempt {
    param([GMarkBench.DesktopSession]$Session)
    # Prefer accessible menu targets (localized names), then caller verifies the
    # split actually happened before accepting this strategy.
    $window = $Session.SelectMainWindow()
    if ($null -eq $window) { return $null }
    $menuElement = $null
    foreach ($menuName in @('视图','View')) {
        $menuElement = Find-UiaElement -Hwnd $window.Hwnd -Name $menuName
        if ($null -ne $menuElement) { break }
    }
    if ($null -eq $menuElement -or -not (Invoke-UiaElementAction -Session $Session -Element $menuElement)) { return $null }
    Start-Sleep -Milliseconds 250
    foreach ($itemName in @('向右拆分','Split Right')) {
        $itemElement = Find-UiaElement -Hwnd $window.Hwnd -Name $itemName
        if ($null -ne $itemElement -and (Invoke-UiaElementAction -Session $Session -Element $itemElement)) {
            Start-Sleep -Milliseconds 1200
            return 'uia_menu_target'
        }
    }
    [void]$Session.PostKeyTap(27, 1)
    Start-Sleep -Milliseconds 200
    return $null
}

function Wait-DocumentWindow {
    param(
        [GMarkBench.DesktopSession]$Session,
        [string]$TitleFragment,
        [int]$TimeoutMs = 30000
    )
    $deadline = [DateTime]::UtcNow.AddMilliseconds($TimeoutMs)
    $window = $null
    while ([DateTime]::UtcNow -lt $deadline) {
        $window = $Session.SelectMainWindow()
        if ($null -ne $window -and $window.Title -like "*$TitleFragment*") {
            return $window
        }
        if ($Session.IsExited) { break }
        Start-Sleep -Milliseconds 10
    }
    return $window
}

function Wait-UiaElementByName {
    param(
        [GMarkBench.DesktopSession]$Session,
        [string]$Name,
        [int]$TimeoutMs = 10000
    )
    $deadline = [DateTime]::UtcNow.AddMilliseconds($TimeoutMs)
    while ([DateTime]::UtcNow -lt $deadline) {
        $window = $Session.SelectMainWindow()
        if ($null -ne $window) {
            $names = @(Get-UiaNamesFast $window.Hwnd)
            if ($names -contains $Name) { return $window }
            if ($Session.IsExited) { break }
        }
        Start-Sleep -Milliseconds 12
    }
    return $null
}

function Get-SessionMetrics {
    param([GMarkBench.DesktopSession]$Session)
    $m = $Session.GetMetrics()
    return @{
        rss_bytes = [long]$m.WorkingSetBytes
        private_bytes = [long]$m.PrivateBytes
        handles = [int]$m.HandleCount
        threads = [int]$m.ThreadCount
        cpu_seconds = [Math]::Round([double]$m.CpuTotalSeconds, 3)
        alive = [bool]$m.Alive
    }
}

function Get-JsonProperty {
    param($Object, [string]$Name)
    # Trace records omit None fields; StrictMode Latest throws on direct access to
    # absent properties, which previously made optional-field events vanish.
    $property = $Object.PSObject.Properties[$Name]
    if ($null -eq $property) { return $null }
    return $property.Value
}

function Get-ParsedTraceEvents {
    param([GMarkBench.DesktopSession]$Session, [int]$StartIndex = 0)
    $result = [Collections.Generic.List[object]]::new()
    foreach ($entry in $Session.GetTraceSince($StartIndex)) {
        if ($entry.Line -like 'gmark_perf *') {
            try {
                $json = $entry.Line.Substring('gmark_perf '.Length)
                $record = $json | ConvertFrom-Json
                $verbosity = Get-JsonProperty -Object $record -Name 'detail'
                $documentFormat = Get-JsonProperty -Object $record -Name 'document_format'
                $documentBackend = Get-JsonProperty -Object $record -Name 'document_backend'
                $openReason = Get-JsonProperty -Object $record -Name 'open_reason'
                $sourceBytes = Get-JsonProperty -Object $record -Name 'source_bytes'
                $value = Get-JsonProperty -Object $record -Name 'value'
                $result.Add([pscustomobject]@{
                    HostMs = $entry.HostMs
                    Event = [string](Get-JsonProperty -Object $record -Name 'event')
                    ElapsedUs = [long](Get-JsonProperty -Object $record -Name 'elapsed_us')
                    SourceBytes = $sourceBytes
                    DocumentFormat = if ($null -ne $documentFormat) { [string]$documentFormat } else { '' }
                    DocumentBackend = if ($null -ne $documentBackend) { [string]$documentBackend } else { '' }
                    OpenReason = if ($null -ne $openReason) { [string]$openReason } else { '' }
                    Detail = if ($null -ne $verbosity) { [string]$verbosity } else { '' }
                    Value = $value
                    Raw = $entry.Line
                })
            }
            catch {
            }
        }
    }
    return $result.ToArray()
}

function Find-LatestTraceEvent {
    param([GMarkBench.DesktopSession]$Session, [string]$EventName, [int]$StartIndex = 0)
    $events = @(Get-ParsedTraceEvents -Session $Session -StartIndex $StartIndex)
    for ($i = $events.Count - 1; $i -ge 0; $i--) {
        if ($events[$i].Event -eq $EventName) { return $events[$i] }
    }
    return $null
}

function Save-WindowPng {
    param([GMarkBench.DesktopSession]$Session, [string]$Path)
    $window = $Session.GetWindow()
    if ($null -eq $window -or $window.Right -le $window.Left -or $window.Bottom -le $window.Top) {
        return $false
    }
    $width = [Math]::Max(1, $window.Right - $window.Left)
    $height = [Math]::Max(1, $window.Bottom - $window.Top)
    $bitmap = [System.Drawing.Bitmap]::new($width, $height)
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    $hdc = $graphics.GetHdc()
    try {
        $printed = [GdiCapture]::PrintWindow($window.Hwnd, $hdc, 2)
    }
    finally {
        $graphics.ReleaseHdc($hdc)
        $graphics.Dispose()
    }
    try {
        $bitmap.Save($Path, [System.Drawing.Imaging.ImageFormat]::Png)
    }
    finally {
        $bitmap.Dispose()
    }
    return [bool]$printed
}

function Get-WindowFrameHash {
    param([GMarkBench.DesktopSession]$Session)
    $window = $Session.GetWindow()
    if ($null -eq $window -or $window.Right -le $window.Left -or $window.Bottom -le $window.Top) { return $null }
    $width = [Math]::Max(1, $window.Right - $window.Left)
    $height = [Math]::Max(1, $window.Bottom - $window.Top)
    $bitmap = [System.Drawing.Bitmap]::new($width, $height, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    $hdc = $graphics.GetHdc()
    try {
        $ok = [GdiCapture]::PrintWindow($window.Hwnd, $hdc, 2)
    }
    finally {
        $graphics.ReleaseHdc($hdc)
        $graphics.Dispose()
    }
    try {
        if (-not $ok) { return $null }
        $rect = [System.Drawing.Rectangle]::new(0, 0, $width, $height)
        $data = $bitmap.LockBits(
            $rect,
            [System.Drawing.Imaging.ImageLockMode]::ReadOnly,
            [System.Drawing.Imaging.PixelFormat]::Format32bppArgb
        )
        try {
            $bytes = [byte[]]::new($data.Stride * $height)
            [Runtime.InteropServices.Marshal]::Copy($data.Scan0, $bytes, 0, $bytes.Length)
            $sha = [Security.Cryptography.SHA256]::Create()
            try {
                return ([BitConverter]::ToString($sha.ComputeHash($bytes)) -replace '-', '').ToLowerInvariant()
            }
            finally { $sha.Dispose() }
        }
        finally { $bitmap.UnlockBits($data) }
    }
    finally { $bitmap.Dispose() }
}

function Get-WindowCropHash {
    param(
        [GMarkBench.DesktopSession]$Session,
        [double]$XFrac0 = 0.0,
        [double]$XFrac1 = 1.0
    )
    # Crops split-pane regions so multi-pane shared edits can be verified by
    # visible pixels without relying on AccessKit exposing both panes.
    $window = $Session.GetWindow()
    if ($null -eq $window -or $window.Right -le $window.Left -or $window.Bottom -le $window.Top) { return $null }
    $width = [Math]::Max(1, $window.Right - $window.Left)
    $height = [Math]::Max(1, $window.Bottom - $window.Top)
    $bitmap = [System.Drawing.Bitmap]::new($width, $height, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    $hdc = $graphics.GetHdc()
    try { $ok = [GdiCapture]::PrintWindow($window.Hwnd, $hdc, 2) }
    finally { $graphics.ReleaseHdc($hdc); $graphics.Dispose() }
    try {
        if (-not $ok) { return $null }
        $x0 = [Math]::Max(0, [int]($XFrac0 * $width))
        $x1 = [Math]::Min($width, [Math]::Max($x0 + 1, [int]($XFrac1 * $width)))
        $rect = [System.Drawing.Rectangle]::new($x0, 0, $x1 - $x0, $height)
        $crop = $bitmap.Clone($rect, $bitmap.PixelFormat)
        try {
            $full = [System.Drawing.Rectangle]::new(0, 0, $crop.Width, $crop.Height)
            $data = $crop.LockBits($full, [System.Drawing.Imaging.ImageLockMode]::ReadOnly, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
            try {
                $bytes = [byte[]]::new($data.Stride * $crop.Height)
                [Runtime.InteropServices.Marshal]::Copy($data.Scan0, $bytes, 0, $bytes.Length)
                $sha = [Security.Cryptography.SHA256]::Create()
                try { return ([BitConverter]::ToString($sha.ComputeHash($bytes)) -replace '-', '').ToLowerInvariant() }
                finally { $sha.Dispose() }
            }
            finally { $crop.UnlockBits($data) }
        }
        finally { $crop.Dispose() }
    }
    finally { $bitmap.Dispose() }
}

function Close-BenchSession {
    param(
        [GMarkBench.DesktopSession]$Session,
        [bool]$Dirty = $false,
        [string]$Action = 'Discard',
        [int]$TimeoutMs = 6000
    )
    $start = [GMarkBench.DesktopSession]::NowMs()
    $graceful = $false
    $windowClosedMs = $null
    $processExitMs = $null
    if (-not $Session.IsExited) {
        $window = $Session.SelectMainWindow()
        if ($null -ne $window) {
            [void]$Session.RequestClose()
            if ($Dirty) {
                $promptDeadline = [DateTime]::UtcNow.AddMilliseconds(1500)
                while ([DateTime]::UtcNow -lt $promptDeadline -and -not $Session.IsExited) {
                    $buttons = @(Find-UiaElementsByName -Hwnd $window.Hwnd -Name $Action)
                    if ($buttons.Count -gt 0) {
                        # For Save, the last matching button belongs to the close
                        # prompt rather than the status bar Save action.
                        $button = $buttons[$buttons.Count - 1]
                        if (Invoke-UiaButton -Element $button) { break }
                    }
                    Start-Sleep -Milliseconds 25
                }
            }
            $deadline = [DateTime]::UtcNow.AddMilliseconds($TimeoutMs)
            while ([DateTime]::UtcNow -lt $deadline) {
                if ($Session.IsExited) {
                    $processExitMs = [Math]::Round([GMarkBench.DesktopSession]::NowMs() - $start, 3)
                    break
                }
                if ($null -eq $windowClosedMs) {
                    if ($null -eq $Session.SelectMainWindow()) {
                        $windowClosedMs = [Math]::Round([GMarkBench.DesktopSession]::NowMs() - $start, 3)
                    }
                }
                else {
                    # Inactive private desktops lack the active-desktop frame wake
                    # that usually drains a deferred GPUI quit; cap the wait after the
                    # window closes so a desktop-boundary hang cannot stall runs.
                    if (([GMarkBench.DesktopSession]::NowMs() - $start - $windowClosedMs) -ge 700) { break }
                }
                Start-Sleep -Milliseconds 20
            }
        }
        $graceful = $Session.IsExited
    }
    else {
        $graceful = $true
        $windowClosedMs = 0.0
        $processExitMs = 0.0
    }
    $elapsed = [Math]::Round([GMarkBench.DesktopSession]::NowMs() - $start, 3)
    $closeMs = if ($null -ne $windowClosedMs) { $windowClosedMs } else { $elapsed }
    return @{ graceful = $graceful; close_ms = $closeMs; window_closed_ms = $windowClosedMs; process_exit_ms = $processExitMs; process_exited = $graceful }
}

function Wait-AppQuiet {
    param(
        [GMarkBench.DesktopSession]$Session,
        [int]$MaxWaitMs = 60000,
        [double]$CpuThresholdPerSecond = 0.30
    )
    # UIA readiness fires before large background parse/layout finishes; wait for
    # two consecutive low-CPU seconds so posted input is not merely queued behind
    # startup work and mislabeled as input latency.
    $start = [GMarkBench.DesktopSession]::NowMs()
    $deadline = $start + $MaxWaitMs
    $previousCpu = $Session.GetMetrics().CpuTotalSeconds
    $previousMs = [GMarkBench.DesktopSession]::NowMs()
    $quiet = 0
    while ([GMarkBench.DesktopSession]::NowMs() -lt $deadline -and -not $Session.IsExited) {
        Start-Sleep -Milliseconds 500
        $metrics = $Session.GetMetrics()
        $now = [GMarkBench.DesktopSession]::NowMs()
        $elapsedSeconds = [Math]::Max(0.001, ($now - $previousMs) / 1000.0)
        $rate = ($metrics.CpuTotalSeconds - $previousCpu) / $elapsedSeconds
        $previousCpu = $metrics.CpuTotalSeconds
        $previousMs = $now
        if ($rate -le $CpuThresholdPerSecond) { $quiet++ } else { $quiet = 0 }
        if ($quiet -ge 4) { break }
    }
    return [Math]::Round([GMarkBench.DesktopSession]::NowMs() - $start, 3)
}

# Opens one real-app session against a profile owned by this run; callers keep
# ownership until their finally releases it or warm startup finishes all samples.
function Open-BenchSession {
    param(
        [string]$ArgumentsText = '',
        [string]$Profile = '',
        [string]$StderrTag = ''
    )
    if ([string]::IsNullOrWhiteSpace($Profile)) {
        $Profile = Get-NewProfile
    }
    else {
        # Profiles shared by warm startup or passed by scenarios remain owned by
        # this run until their explicit lifecycle finally releases them.
        $null = Assert-BenchOwnedProfile -State $script:ProfileState -Path $Profile
    }
    $session = [GMarkBench.DesktopSession]::new(
        $Executable,
        $ArgumentsText,
        $Profile,
        $script:LogDirectory,
        $true,
        $true
    )
    return @{ Session = $session; Profile = $Profile }
}

function Set-DocMode {
    param(
        [GMarkBench.DesktopSession]$Session,
        [string]$TargetMode,
        [int]$TimeoutMs = 6000
    )
    $labels = @{
        Live = @('Live', '实时编辑')
        Source = @('Source', '源码')
        Split = @('Split', '分屏')
        Preview = @('Preview', '预览')
    }
    $rows = @{ Live = 233; Source = 184; Split = 134; Preview = 85 }
    $window = $Session.SelectMainWindow()
    if ($null -eq $window) { throw 'No window for mode switch' }
    $current = Get-DocumentStatus -Hwnd $window.Hwnd
    if ($labels[$TargetMode] -contains $current) {
        return @{ ok = $true; ms = 0.0; status = $current }
    }
    $iconX = [int]($window.ClientWidth - 86)
    $iconY = [int]($window.ClientHeight - 15)
    [void]$Session.PostClick($iconX, $iconY, $true)
    Start-Sleep -Milliseconds 180
    $itemX = [int]($window.ClientWidth - 192)
    $itemY = [int]($window.ClientHeight - $rows[$TargetMode])
    $sent = [GMarkBench.DesktopSession]::NowMs()
    [void]$Session.PostClick($itemX, $itemY, $true)
    $deadline = [DateTime]::UtcNow.AddMilliseconds($TimeoutMs)
    $status = ''
    while ([DateTime]::UtcNow -lt $deadline) {
        $status = Get-DocumentStatus -Hwnd $window.Hwnd
        if ($labels[$TargetMode] -contains $status) { break }
        if ($Session.IsExited) { break }
        Start-Sleep -Milliseconds 5
    }
    $elapsed = [Math]::Round([GMarkBench.DesktopSession]::NowMs() - $sent, 3)
    $ok = $labels[$TargetMode] -contains $status
    if (-not $ok) {
        # Close a stuck popover through Escape so subsequent scenarios stay usable.
        [void]$Session.PostKeyTap(27, 1)
    }
    return @{ ok = $ok; ms = $elapsed; status = $status }
}

function Invoke-GoToLine {
    param(
        [GMarkBench.DesktopSession]$Session,
        [int]$Line,
        [int]$TimeoutMs = 5000,
        [int]$PostEnterWaitMs = 600
    )
    $window = $Session.SelectMainWindow()
    if ($null -eq $window) { return $false }
    $go = Find-UiaElement -Hwnd $window.Hwnd -Name 'Go to line'
    if ($null -eq $go) { return $false }
    if (-not (Invoke-UiaButton -Element $go)) { return $false }
    # Wait until the overlay input appears; it has no ValuePattern, so digits are
    # posted as ordinary WM_CHAR input to the focused overlay field.
    $deadline = [DateTime]::UtcNow.AddMilliseconds($TimeoutMs)
    $overlay = $null
    while ([DateTime]::UtcNow -lt $deadline) {
        $overlay = Find-UiaElement -Hwnd $window.Hwnd -Name 'Go to line or byte'
        if ($null -ne $overlay) { break }
        Start-Sleep -Milliseconds 15
    }
    if ($null -eq $overlay) { return $false }
    # Let the overlay focus settle before posting digits; immediately posting after
    # node appearance raced focus and dropped the Go-to-line submission.
    Start-Sleep -Milliseconds 600
    [void]$Session.PostText([string]$Line)
    Start-Sleep -Milliseconds 150
    [void]$Session.PostKeyTap(13, 0x1C)
    # AccessKit can keep the now-hidden navigation node in its UIA tree even after
    # the overlay closes; do not use its absence as the completion signal.
    Start-Sleep -Milliseconds $PostEnterWaitMs
    return $true
}

function Wait-TypingTrace {
    param(
        [GMarkBench.DesktopSession]$Session,
        [double]$SentHostMs,
        [int]$TraceStart,
        [int]$TimeoutMs
    )
    $deadline = [DateTime]::UtcNow.AddMilliseconds($TimeoutMs)
    while ([DateTime]::UtcNow -lt $deadline) {
        $events = @(Get-ParsedTraceEvents -Session $Session -StartIndex $TraceStart)
        foreach ($event in $events) {
            if ($event.Event -eq 'typing_to_gpui_text_paint') {
                return @{
                    found = $true
                    elapsed_ms = [Math]::Round($event.ElapsedUs / 1000.0, 3)
                    host_roundtrip_ms = [Math]::Round($event.HostMs - $SentHostMs, 3)
                    event = $event
                }
            }
        }
        if ($Session.IsExited) { break }
        Start-Sleep -Milliseconds 2
    }
    return @{ found = $false; elapsed_ms = $null; host_roundtrip_ms = $null; event = $null }
}

function Measure-TypingSequence {
    param(
        [GMarkBench.DesktopSession]$Session,
        [string]$Scenario,
        [string]$Group,
        [string]$Fixture,
        [long]$FixtureBytes,
        [long]$FixtureLines,
        [string]$Location,
        [int]$Count,
        [string]$Char = 'x',
        [int]$PerSampleTimeoutMs = 5000,
        [switch]$FixedSampleCount
    )
    $completed = 0
    $effectiveCount = $Count
    for ($i = 1; $i -le $effectiveCount; $i++) {
        if ($Session.IsExited) {
            Add-BenchSample -Scenario $Scenario -Group $Group -Fixture $Fixture -FixtureBytes $FixtureBytes -FixtureLines $FixtureLines -Location $Location -Status 'failed' -Notes 'process exited before sample'
            break
        }
        $traceStart = $Session.TraceCount
        $sent = $Session.PostText($Char)
        $wait = Wait-TypingTrace -Session $Session -SentHostMs $sent -TraceStart $traceStart -TimeoutMs $PerSampleTimeoutMs
        if ($wait.found) {
            $completed++
            # Baseline full-document work grows superlinearly; keep one or two
            # samples on slow sizes unless the caller explicitly requests fixed
            # steady-state multi-samples (e.g. PERF13 11 = first + 10 steady).
            if (-not $FixedSampleCount) {
                if ($completed -eq 1 -and $wait.elapsed_ms -gt 8000) { $effectiveCount = 1 }
                elseif ($completed -eq 1 -and $wait.elapsed_ms -gt 1000 -and $effectiveCount -gt 2) { $effectiveCount = 2 }
            }
            # Memory is read after the paint trace is captured, so it is session
            # context in the same raw sample without changing elapsed_ms.
            $mem = Get-SessionMetrics -Session $Session
            Add-BenchSample -Scenario $Scenario -Group $Group -Fixture $Fixture -FixtureBytes $FixtureBytes -FixtureLines $FixtureLines -Location $Location -Boundary 'GPUI text element paint; elapsed_us shown by app trace; host_roundtrip includes queued message and trace write; not OS present' -Metrics @{
                elapsed_ms = $wait.elapsed_ms
                host_roundtrip_ms = $wait.host_roundtrip_ms
                sample_index = $i
                typing_phase = if ($i -eq 1) { 'first' } else { 'steady' }
                rss_bytes = [long]$mem.rss_bytes
                private_bytes = [long]$mem.private_bytes
                handles = [int]$mem.handles
                threads = [int]$mem.threads
                cpu_seconds = [double]$mem.cpu_seconds
            }
        }
        else {
            $rawSince = @($Session.GetTraceSince($traceStart) | ForEach-Object { $_.Line })
            $parsedSince = @(Get-ParsedTraceEvents -Session $Session -StartIndex $traceStart | ForEach-Object { $_.Event })
            $debug = "traceStart=$traceStart traceCount=$($Session.TraceCount) raw=$($rawSince.Count) parsed=$($parsedSince -join ',') postType=$($sent.GetType().Name)"
            Add-BenchSample -Scenario $Scenario -Group $Group -Fixture $Fixture -FixtureBytes $FixtureBytes -FixtureLines $FixtureLines -Location $Location -Status 'timeout' -Notes "no typing_to_gpui_text_paint trace within ${PerSampleTimeoutMs}ms; $debug"
            break
        }
    }
    return $completed
}

function Invoke-StartupScenario {
    param([bool]$Warm)
    $scenario = if ($Warm) { 'startup_warm' } else { 'startup_cold' }
    $group = $scenario
    # Warm startup intentionally shares one owned profile across its warm-up and
    # all samples; it is released once after the whole scenario. Cold samples own
    # one fresh profile each and release it inside the per-sample finally.
    $warmProfile = if ($Warm) { Get-NewProfile } else { $null }
    try {
        if ($Warm) {
            $warmSession = $null
            try {
                $warmup = Open-BenchSession -Profile $warmProfile
                $warmSession = $warmup.Session
                $null = $warmSession.WaitForWindow(20000, $true)
                $null = Wait-UiaElementByName -Session $warmSession -Name 'Live rendered view' -TimeoutMs 20000
                Start-Sleep -Milliseconds 300
                $null = Close-BenchSession -Session $warmSession -Dirty $false -TimeoutMs 4000
            }
            finally {
                if ($null -ne $warmSession) { $warmSession.Dispose() }
            }
        }
        for ($sample = 1; $sample -le $StartupSamples; $sample++) {
            $profile = if ($Warm) { $warmProfile } else { Get-NewProfile }
            $session = $null
            try {
                $opened = Open-BenchSession -Profile $profile
                $session = $opened.Session
                $launchMs = $session.LaunchMs
                $firstWindow = $session.WaitForWindow(20000, $true)
                $firstMs = if ($null -ne $firstWindow) { [Math]::Round($session.WindowObservedMs - $launchMs, 3) } else { $null }
                $readyWindow = Wait-UiaElementByName -Session $session -Name 'Live rendered view' -TimeoutMs 20000
                $readyMs = [Math]::Round([GMarkBench.DesktopSession]::NowMs() - $launchMs, 3)
                $metrics = Get-SessionMetrics -Session $session
                $closed = Close-BenchSession -Session $session -Dirty $false -TimeoutMs 5000
                $metrics['exit_ms'] = $closed.close_ms
                $metrics['graceful_close'] = $closed.graceful
                $status = if ($null -ne $readyWindow -and $null -ne $firstWindow) { 'ok' } else { 'failed' }
                Add-BenchSample -Scenario $scenario -Group $group -Location 'empty_profile' -Status $status -Boundary 'CreateProcess to first visible top-level window / first accessible workbench tree (UIA polling); not OS present' -Metrics @{
                    first_window_ms = $firstMs
                    workbench_ready_ms = $readyMs
                    rss_bytes = $metrics.rss_bytes
                    private_bytes = $metrics.private_bytes
                    handles = $metrics.handles
                    threads = $metrics.threads
                    cpu_seconds = $metrics.cpu_seconds
                    exit_ms = $metrics.exit_ms
                    graceful_close = $metrics.graceful_close
                    sample_index = $sample
                }
            }
            catch {
                Add-BenchSample -Scenario $scenario -Group $group -Status 'error' -Notes $_.Exception.Message -Boundary 'createprocess launch to UIA ready'
            }
            finally {
                if ($null -ne $session) { $session.Dispose() }
                if (-not $Warm) { $null = Close-BenchProfile -Path $profile }
            }
        }
    }
    finally {
        if ($Warm -and $null -ne $warmProfile) { $null = Close-BenchProfile -Path $warmProfile }
    }
}
# Each open sample owns a fresh profile; cleanup runs in finally even when launch
# or readiness waiting throws, and never reuses another sample's directory.
function Invoke-OpenScenario {
    $fixtures = Get-FixtureMap
    $order = @('mixed-10kb.md','mixed-100kb.md','mixed-1mb.md','mixed-5mb.md','mixed-10mb.md','mixed-1k-lines.md','mixed-100k-lines.md','mixed-100mb.md')
    if ($IncludeGigabyte) { $order += 'mixed-1gb.md' }
    foreach ($name in $order) {
        if (-not $fixtures.ContainsKey($name)) { continue }
        if ($FixtureFilter.Count -gt 0 -and $FixtureFilter -notcontains $name) { continue }
        $fixture = $fixtures[$name]
        $countDefault = if ($fixture.size_bytes -ge 2000000) { 1 } else { $OpenSamples }
        $count = [Math]::Min($OpenSamples, $countDefault)
        for ($sample = 1; $sample -le $count; $sample++) {
            $profile = Get-NewProfile
            $session = $null
            try {
                $argsText = '"' + [string]$fixture.path + '"'
                $opened = Open-BenchSession -ArgumentsText $argsText -Profile $profile
                $session = $opened.Session
                $firstWindow = $session.WaitForWindow(30000, $true)
                $firstMs = if ($null -ne $firstWindow) { [Math]::Round($session.WindowObservedMs - $session.LaunchMs, 3) } else { $null }
                $window = Wait-DocumentWindow -Session $session -TitleFragment $name -TimeoutMs 240000
                $docWindowMs = [Math]::Round([GMarkBench.DesktopSession]::NowMs() - $session.LaunchMs, 3)
                $modeNode = if ($fixture.size_bytes -ge 100000000) { 'Source editor' } else { 'Live rendered view' }
                $readyWindow = $null
                if ($null -ne $window) {
                    $readyWindow = Wait-UiaElementByName -Session $session -Name $modeNode -TimeoutMs 240000
                }
                $readyMs = [Math]::Round([GMarkBench.DesktopSession]::NowMs() - $session.LaunchMs, 3)
                $trace = @(Get-ParsedTraceEvents -Session $session)
                $openPlan = $null
                foreach ($event in $trace) {
                    if ($event.Event -eq 'document_open_plan') { $openPlan = $event }
                }
                $metrics = Get-SessionMetrics -Session $session
                $closed = Close-BenchSession -Session $session -Dirty $false -TimeoutMs 20000
                $metrics['exit_ms'] = $closed.close_ms
                $metrics['graceful_close'] = $closed.graceful
                $status = if ($null -ne $window -and $null -ne $readyWindow) { 'ok' } else { 'failed' }
                if ($null -ne $openPlan) {
                    $metrics['open_plan_elapsed_ms'] = [Math]::Round($openPlan.ElapsedUs / 1000.0, 3)
                    $metrics['open_plan_host_ms'] = [Math]::Round($openPlan.HostMs - $session.LaunchMs, 3)
                    $metrics['open_plan_source_bytes'] = [long]$openPlan.SourceBytes
                }
                $notes = if ($null -ne $openPlan) {
                    "backend=$($openPlan.DocumentBackend);reason=$($openPlan.OpenReason);format=$($openPlan.DocumentFormat)"
                } else { 'document_open_plan trace missing' }
                Add-BenchSample -Scenario 'open' -Group "open:$name" -Fixture $name -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Location 'launch_to_accessible_view' -Status $status -Boundary 'CreateProcess to document title and first accessible view node; open_plan trace has internal probe elapsed' -Notes $notes -Metrics @{
                    first_window_ms = $firstMs
                    document_window_ms = $docWindowMs
                    accessible_ready_ms = $readyMs
                    rss_bytes = $metrics.rss_bytes
                    private_bytes = $metrics.private_bytes
                    handles = $metrics.handles
                    threads = $metrics.threads
                    cpu_seconds = $metrics.cpu_seconds
                    open_plan_elapsed_ms = $metrics.open_plan_elapsed_ms
                    open_plan_host_ms = $metrics.open_plan_host_ms
                    open_plan_source_bytes = $metrics.open_plan_source_bytes
                    exit_ms = $metrics.exit_ms
                    graceful_close = $metrics.graceful_close
                    sample_index = $sample
                }
            }
            catch {
                Add-BenchSample -Scenario 'open' -Group "open:$name" -Fixture $name -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Status 'error' -Notes $_.Exception.Message
            }
            finally {
                if ($null -ne $session) { $session.Dispose() }
                $null = Close-BenchProfile -Path $profile
            }
        }
    }
}
# Owns one profile per fixture and copy; finally releases it through validated
# cleanup, including failures raised before the first sample is recorded.
function Invoke-TypingScenario {
    $fixtures = Get-FixtureMap
    $order = @('mixed-10kb.md','mixed-100kb.md','mixed-1mb.md','mixed-5mb.md','mixed-10mb.md','mixed-1k-lines.md','mixed-100k-lines.md')
    foreach ($name in $order) {
        if (-not $fixtures.ContainsKey($name)) { continue }
        if ($FixtureFilter.Count -gt 0 -and $FixtureFilter -notcontains $name) { continue }
        $fixture = $fixtures[$name]
        $profile = Get-NewProfile
        $copyPath = Join-Path $profile 'doc.md'
        Copy-Item -LiteralPath ([string]$fixture.path) -Destination $copyPath -Force
        $session = $null
         try {
            $opened = Open-BenchSession -ArgumentsText ('"' + $copyPath + '"') -Profile $profile
            $session = $opened.Session
            $window = Wait-DocumentWindow -Session $session -TitleFragment 'doc.md' -TimeoutMs 120000
            if ($null -eq $window) { throw 'document window did not appear' }
            $ready = Wait-UiaElementByName -Session $session -Name 'Live rendered view' -TimeoutMs 120000
            if ($null -eq $ready) { throw 'Live rendered view did not become accessible' }
            $settleMs = Wait-AppQuiet -Session $session -MaxWaitMs 60000
            Add-BenchSample -Scenario 'typing' -Group "typing_settle:$name" -Fixture $name -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Location 'quiet_before_input' -Status 'ok' -Boundary 'poll process CPU every 500ms until 4 consecutive low-CPU samples; avoids queueing input behind startup work' -Metrics @{ settle_ms = $settleMs }
            $window = $session.SelectMainWindow()
            $clickX = [int]($window.ClientWidth * 0.25)
            $clickY = [int]($window.ClientHeight * 0.28)
            # In the mixed fixture this initial-viewport click lands on the H2
            # heading area (not an ordinary paragraph line); head is a viewport
            # click location, unlike mid/end which use GoToLine cycle offset 5.
            # Use typing_plain/proof_plain for exact ordinary-prose line checks.
            [void]$session.PostClick($clickX, $clickY, $true)
            Start-Sleep -Milliseconds 250
            $isLargeDoc = ([long]$fixture.size_bytes -gt 4000000)
            $fixedLarge = $isLargeDoc -and $LargeDocTypingSamples -gt 0
            if ($fixedLarge) { $count = $LargeDocTypingSamples }
            elseif ($fixture.size_bytes -le 100000) { $count = $TypingSamples }
            elseif ($fixture.size_bytes -le 1000000) { $count = [Math]::Min($TypingSamples, 4) }
            elseif ($fixture.size_bytes -le 4000000) { $count = [Math]::Min($TypingSamples, 2) }
            else { $count = 1 }
            $count = [Math]::Max(1, $count)
            $okCount = Measure-TypingSequence -Session $session -Scenario 'typing' -Group "typing_live_head:$name" -Fixture $name -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Location 'live_head' -Count $count -PerSampleTimeoutMs $TypingTimeoutMs -FixedSampleCount:$fixedLarge
            Add-BenchSample -Scenario 'typing' -Group "typing_live_head:$name" -Fixture $name -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Location 'live_head_completed' -Status 'meta' -Boundary 'summary count only; mixed head click is viewport H2 area, not exact ordinary paragraph line' -Notes 'head_scope=viewport_click_0.25w_0.28h_h2_heading_area_in_mixed_fixture' -Metrics @{ completed_samples = $okCount; requested_samples = $count }
            if ($name -in @('mixed-10kb.md','mixed-100k-lines.md')) {
                $null = Measure-TypingSequence -Session $session -Scenario 'typing' -Group "typing_live_cjk_direct:$name" -Fixture $name -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Location 'live_cjk_direct_wm_char' -Count 2 -Char '中' -PerSampleTimeoutMs $TypingTimeoutMs
            }
            # Fixture cycles are 41 lines and each starts its ordinary paragraph at
            # line offset 5, excluding headings, tables, math, and Mermaid blocks.
            $lines = [long]$fixture.lines
            $cycleLen = 41
            $cycles = [Math]::Max(1, [int][Math]::Floor($lines / $cycleLen))
            $midCycle = [Math]::Max(1, [int][Math]::Floor($cycles / 2))
            $endCycle = [Math]::Max(1, $cycles - 1)
            $positions = @(
                @{ name = 'live_mid'; line = ($midCycle * $cycleLen + 5) },
                @{ name = 'live_end'; line = ($endCycle * $cycleLen + 5) }
            )
            foreach ($position in $positions) {
                $locationName = $position.name.Substring('live_'.Length)
                if ($TypingLocations -notcontains $locationName) { continue }
                $targetLine = [int][Math]::Min([Math]::Max(1, $position.line), $lines)
                $jumped = Invoke-GoToLine -Session $session -Line $targetLine -TimeoutMs 20000 -PostEnterWaitMs $(if ($fixture.size_bytes -gt 1000000) { 3000 } else { 600 })
                if (-not $jumped) {
                    Add-BenchSample -Scenario 'typing' -Group ("typing_" + $position.name + ":$name") -Fixture $name -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Location $position.name -Status 'failed' -Notes "Go to line $targetLine did not complete"
                    continue
                }
                Start-Sleep -Milliseconds 120
                # Go to line centers the target line, but keyboard focus needs a
                # click in the editor; click its visible row to place the caret.
                $focusWindow = $session.SelectMainWindow()
                $focusX = [int]($focusWindow.ClientWidth * 0.25)
                $focusY = [int]($focusWindow.ClientHeight * 0.5)
                [void]$session.PostClick($focusX, $focusY, $true)
                Start-Sleep -Milliseconds $(if ($fixture.size_bytes -gt 1000000) { 800 } else { 180 })
                $completed = Measure-TypingSequence -Session $session -Scenario 'typing' -Group ("typing_" + $position.name + ":$name") -Fixture $name -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Location $position.name -Count $count -PerSampleTimeoutMs $TypingTimeoutMs -FixedSampleCount:$fixedLarge
                Add-BenchSample -Scenario 'typing' -Group ("typing_" + $position.name + ":$name") -Fixture $name -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Location "$($position.name)_completed" -Status 'meta' -Boundary 'summary count only' -Notes "target_line=$targetLine" -Metrics @{ completed_samples = $completed; requested_samples = $count; target_line = $targetLine }
            }
            $closed = Close-BenchSession -Session $session -Dirty $true -Action 'Discard' -TimeoutMs 3000
            Add-BenchSample -Scenario 'typing' -Group "typing_close:$name" -Fixture $name -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Location 'close_discard' -Status $(if ($closed.graceful) { 'ok' } else { 'failed' }) -Metrics @{ close_ms = $closed.close_ms; graceful_close = $closed.graceful }
        }
        catch {
            Add-BenchSample -Scenario 'typing' -Group "typing:$name" -Fixture $name -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Status 'error' -Notes $_.Exception.Message
        }
        finally {
            if ($null -ne $session) { $session.Dispose() }
            $null = Close-BenchProfile -Path $profile
        }
    }
}

# Mode-switch scenario owns one profile and releases it through the shared
# validation path in finally, propagating cleanup failures.
function Invoke-ModesScenario {
    $fixtures = Get-FixtureMap
    $fixture = $fixtures['mixed-100kb.md']
    $profile = Get-NewProfile
    $copyPath = Join-Path $profile 'doc.md'
    Copy-Item -LiteralPath ([string]$fixture.path) -Destination $copyPath -Force
    $session = $null
     try {
        $opened = Open-BenchSession -ArgumentsText ('"' + $copyPath + '"') -Profile $profile
        $session = $opened.Session
        $window = Wait-DocumentWindow -Session $session -TitleFragment 'doc.md' -TimeoutMs 120000
        $null = Wait-UiaElementByName -Session $session -Name 'Live rendered view' -TimeoutMs 120000
        Start-Sleep -Milliseconds 300
        $cycle = 0
        foreach ($target in @('Source','Split','Preview','Live')) {
            $cycle++
            $result = Set-DocMode -Session $session -TargetMode $target
            if ($target -in @('Source','Split','Preview')) {
                $png = Join-Path $script:ScreenshotDirectory ("mode-$($target.ToLowerInvariant()).png")
                [void](Save-WindowPng -Session $session -Path $png)
            }
            Add-BenchSample -Scenario 'modes' -Group "mode_switch:$target" -Fixture 'mixed-100kb.md' -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Location $target -Status $(if ($result.ok) { 'ok' } else { 'failed' }) -Boundary 'mouse picker selection to UIA ValuePattern mode label change; external poll, not frame present' -Notes "status=$($result.status)" -Metrics @{ poll_ms = $result.ms; cycle = $cycle }
        }
        if ($ModeSwitchSamples -gt 1) {
            for ($repeat = 2; $repeat -le $ModeSwitchSamples; $repeat++) {
                foreach ($target in @('Source','Split','Preview','Live')) {
                    $result = Set-DocMode -Session $session -TargetMode $target
                    Add-BenchSample -Scenario 'modes' -Group "mode_switch:$target" -Fixture 'mixed-100kb.md' -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Location $target -Status $(if ($result.ok) { 'ok' } else { 'failed' }) -Boundary 'mouse picker selection to UIA ValuePattern mode label change; external poll, not frame present' -Notes "status=$($result.status)" -Metrics @{ poll_ms = $result.ms; cycle = $repeat }
                }
            }
        }
        $closed = Close-BenchSession -Session $session -Dirty $false -TimeoutMs 5000
        Add-BenchSample -Scenario 'modes' -Group 'modes_close' -Fixture 'mixed-100kb.md' -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Status $(if ($closed.graceful) { 'ok' } else { 'failed' }) -Metrics @{ close_ms = $closed.close_ms; graceful_close = $closed.graceful }
    }
    catch {
        Add-BenchSample -Scenario 'modes' -Group 'modes' -Status 'error' -Notes $_.Exception.Message
    }
    finally {
        if ($null -ne $session) { $session.Dispose() }
        $null = Close-BenchProfile -Path $profile
    }
}

# Scroll scenario owns one profile and releases it through the shared validated
# cleanup path in finally; no direct recursive deletion exists here.
function Invoke-ScrollScenario {
    $fixtures = Get-FixtureMap
    $fixture = $fixtures['mixed-100kb.md']
    $profile = Get-NewProfile
    $copyPath = Join-Path $profile 'doc.md'
    Copy-Item -LiteralPath ([string]$fixture.path) -Destination $copyPath -Force
    $session = $null
     try {
        $opened = Open-BenchSession -ArgumentsText ('"' + $copyPath + '"') -Profile $profile
        $session = $opened.Session
        $window = Wait-DocumentWindow -Session $session -TitleFragment 'doc.md' -TimeoutMs 120000
        $null = Wait-UiaElementByName -Session $session -Name 'Live rendered view' -TimeoutMs 120000
        Start-Sleep -Milliseconds 400
        $window = $session.SelectMainWindow()
        $cx = [int]($window.ClientWidth * 0.5)
        $cy = [int]($window.ClientHeight * 0.5)
        [void]$session.PostMouseMove($cx, $cy, 0)
        Start-Sleep -Milliseconds 120
        for ($sample = 1; $sample -le $ScrollSamples; $sample++) {
            $captureStart = [GMarkBench.DesktopSession]::NowMs()
            $before = Get-WindowFrameHash -Session $session
            $captureMs = [Math]::Round([GMarkBench.DesktopSession]::NowMs() - $captureStart, 3)
            [void]$session.PostMouseMove($cx, $cy, 0)
            Start-Sleep -Milliseconds 30
            $sent = [GMarkBench.DesktopSession]::NowMs()
            [void]$session.PostWheel($cx, $cy, -360)
            $firstChange = $null
            $lastChange = $null
            $changes = 0
            $lastHash = $before
            $deadline = [DateTime]::UtcNow.AddSeconds(3)
            $stableSince = $null
            while ([DateTime]::UtcNow -lt $deadline) {
                $hash = Get-WindowFrameHash -Session $session
                $now = [GMarkBench.DesktopSession]::NowMs()
                if ($null -ne $hash -and $hash -ne $lastHash) {
                    if ($null -eq $firstChange) { $firstChange = $now - $sent }
                    $lastChange = $now - $sent
                    $changes++
                    $lastHash = $hash
                    $stableSince = $now
                }
                elseif ($null -ne $lastChange) {
                    if ($null -ne $stableSince -and ($now - $stableSince) -ge 250) { break }
                }
                elseif (($now - $sent) -gt 1000) { break }
                Start-Sleep -Milliseconds 12
            }
            $ok = ($null -ne $firstChange) -and ($changes -gt 0)
            $settle = if ($null -ne $lastChange) { [Math]::Round($lastChange + 250.0, 3) } else { $null }
            Add-BenchSample -Scenario 'scroll' -Group 'scroll_live_wheel' -Fixture 'mixed-100kb.md' -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Location 'live_center_wheel' -Status $(if ($ok) { 'ok' } else { 'failed' }) -Boundary 'host post to first/last PrintWindow full-window pixel hash change; includes capture/poll overhead, not compositor present' -Metrics @{
                first_change_ms = if ($null -ne $firstChange) { [Math]::Round($firstChange, 3) } else { $null }
                settle_ms = $settle
                changes = $changes
                capture_ms = $captureMs
                sample_index = $sample
            }
            if ($sample -eq 1) {
                [void](Save-WindowPng -Session $session -Path (Join-Path $script:ScreenshotDirectory 'scroll-after.png'))
            }
        }
        $closed = Close-BenchSession -Session $session -Dirty $false -TimeoutMs 5000
        Add-BenchSample -Scenario 'scroll' -Group 'scroll_close' -Fixture 'mixed-100kb.md' -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Status $(if ($closed.graceful) { 'ok' } else { 'failed' }) -Metrics @{ close_ms = $closed.close_ms; graceful_close = $closed.graceful }
    }
    catch {
        Add-BenchSample -Scenario 'scroll' -Group 'scroll' -Status 'error' -Notes $_.Exception.Message
    }
    finally {
        if ($null -ne $session) { $session.Dispose() }
        $null = Close-BenchProfile -Path $profile
    }
}

# IME probe owns one profile and releases it through the shared validated cleanup
# path in finally, even if probing throws.
function Invoke-ImeProbeScenario {
    $fixtures = Get-FixtureMap
    $fixture = $fixtures['mixed-10kb.md']
    $profile = Get-NewProfile
    $copyPath = Join-Path $profile 'doc.md'
    Copy-Item -LiteralPath ([string]$fixture.path) -Destination $copyPath -Force
    $session = $null
     try {
        $opened = Open-BenchSession -ArgumentsText ('"' + $copyPath + '"') -Profile $profile
        $session = $opened.Session
        $window = Wait-DocumentWindow -Session $session -TitleFragment 'doc.md' -TimeoutMs 120000
        $null = Wait-UiaElementByName -Session $session -Name 'Live rendered view' -TimeoutMs 120000
        Start-Sleep -Milliseconds 300
        $window = $session.SelectMainWindow()
        [void]$session.PostClick([int]($window.ClientWidth * 0.25), [int]($window.ClientHeight * 0.19), $true)
        Start-Sleep -Milliseconds 200
        $traceStart = $session.TraceCount
        $sent = [GMarkBench.DesktopSession]::NowMs()
        [void]$session.PostImeStart()
        Start-Sleep -Milliseconds 60
        # CS_INSERTCHAR (0x2000) with the UTF-16 code unit for the CJK character U+4F60 is an app
        # message-handler probe only; it is not a native IME candidate session.
        [void]$session.PostImeComposition(0x2000, 0x4F60)
        Start-Sleep -Milliseconds 500
        $events = @(Get-ParsedTraceEvents -Session $session -StartIndex $traceStart)
        $preedit = $null
        foreach ($event in $events) { if ($event.Event -eq 'ime_preedit_to_gpui_text_paint') { $preedit = $event } }
        $imeLines = 0
        try {
            $imeLines = @(Get-Content -LiteralPath $session.StderrPath -ErrorAction Stop | Where-Object { $_ -match 'gmark_ime|composition|ime_' }).Count
        }
        catch {
            $imeLines = -1
        }
        [void](Save-WindowPng -Session $session -Path (Join-Path $script:ScreenshotDirectory 'ime-synthetic-preedit.png'))
        [void]$session.PostImeEnd()
        Start-Sleep -Milliseconds 200
        Add-BenchSample -Scenario 'ime_synthetic_probe' -Group 'ime_preedit_synthetic' -Fixture 'mixed-10kb.md' -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Location 'synthetic_CS_INSERTCHAR' -Status $(if ($null -ne $preedit) { 'ok' } else { 'unavailable' }) -Boundary 'WM_IME_STARTCOMPOSITION + CS_INSERTCHAR message probe; native IME candidate pipeline/commit not exercised on inactive desktop' -Notes "ime_log_lines=$imeLines" -Metrics @{
            preedit_trace_found = ($null -ne $preedit)
            elapsed_ms = if ($null -ne $preedit) { [Math]::Round($preedit.ElapsedUs / 1000.0, 3) } else { $null }
            host_roundtrip_ms = if ($null -ne $preedit) { [Math]::Round($preedit.HostMs - $sent, 3) } else { $null }
            ime_log_lines = $imeLines
        }
        $closed = Close-BenchSession -Session $session -Dirty $true -Action 'Discard' -TimeoutMs 3000
        Add-BenchSample -Scenario 'ime_synthetic_probe' -Group 'ime_probe_close' -Fixture 'mixed-10kb.md' -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Status $(if ($closed.graceful) { 'ok' } else { 'failed' }) -Metrics @{ close_ms = $closed.close_ms; graceful_close = $closed.graceful }
    }
    catch {
        Add-BenchSample -Scenario 'ime_synthetic_probe' -Group 'ime_probe' -Status 'error' -Notes $_.Exception.Message
    }
    finally {
        if ($null -ne $session) { $session.Dispose() }
        $null = Close-BenchProfile -Path $profile
    }
}

# Drag scenario owns one profile and releases it through the shared validated
# cleanup path in finally.
function Invoke-DragScenario {
    $fixtures = Get-FixtureMap
    $fixture = $fixtures['mixed-10kb.md']
    $profile = Get-NewProfile
    $copyPath = Join-Path $profile 'doc.md'
    Copy-Item -LiteralPath ([string]$fixture.path) -Destination $copyPath -Force
    $session = $null
     try {
        $opened = Open-BenchSession -ArgumentsText ('"' + $copyPath + '"') -Profile $profile
        $session = $opened.Session
        $window = Wait-DocumentWindow -Session $session -TitleFragment 'doc.md' -TimeoutMs 120000
        $null = Wait-UiaElementByName -Session $session -Name 'Live rendered view' -TimeoutMs 120000
        Start-Sleep -Milliseconds 300
        $window = $session.SelectMainWindow()
        $x1 = [int]($window.ClientWidth * 0.25)
        $y1 = [int]($window.ClientHeight * 0.40)
        $x2 = [int]($window.ClientWidth * 0.55)
        $y2 = [int]($window.ClientHeight * 0.42)
        # First click into the paragraph to focus the editable block; pointer
        # selection on an unfocused block otherwise defers until focus settles.
        [void]$session.PostClick($x1, $y1, $true)
        Start-Sleep -Milliseconds 250
        $traceStart = $session.TraceCount
        [void]$session.PostMouseMove(($x1 - 20), $y1, 0)
        Start-Sleep -Milliseconds 40
        $sent = [GMarkBench.DesktopSession]::NowMs()
        [void]$session.PostMouseButton($true, $true, ($x1 - 20), $y1)
        for ($step = 1; $step -le 8; $step++) {
            $mx = [int]($x1 + (($x2 - $x1) * $step / 8))
            $my = [int]($y1 + (($y2 - $y1) * $step / 8))
            [void]$session.PostMouseMove($mx, $my, 1)
            Start-Sleep -Milliseconds 25
        }
        [void]$session.PostMouseButton($true, $false, $x2, $y2)
        Start-Sleep -Milliseconds 500
        $events = @(Get-ParsedTraceEvents -Session $session -StartIndex $traceStart)
        $drag = $null
        foreach ($event in $events) { if ($event.Event -eq 'selection_drag_to_gpui_text_paint') { $drag = $event } }
        [void](Save-WindowPng -Session $session -Path (Join-Path $script:ScreenshotDirectory 'drag-selection.png'))
        Add-BenchSample -Scenario 'drag' -Group 'selection_drag' -Fixture 'mixed-10kb.md' -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Location 'live_text_drag' -Status $(if ($null -ne $drag) { 'ok' } else { 'trace_missing' }) -Boundary 'posted WM_LBUTTONDOWN/MOUSEMOVE/UP to GPUI text paint trace; not OS pointer queue' -Metrics @{
            drag_trace_found = ($null -ne $drag)
            elapsed_ms = if ($null -ne $drag) { [Math]::Round($drag.ElapsedUs / 1000.0, 3) } else { $null }
            host_roundtrip_ms = if ($null -ne $drag) { [Math]::Round($drag.HostMs - $sent, 3) } else { $null }
        }
        $closed = Close-BenchSession -Session $session -Dirty $false -TimeoutMs 5000
        Add-BenchSample -Scenario 'drag' -Group 'drag_close' -Fixture 'mixed-10kb.md' -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Status $(if ($closed.graceful) { 'ok' } else { 'failed' }) -Metrics @{ close_ms = $closed.close_ms; graceful_close = $closed.graceful }
    }
    catch {
        Add-BenchSample -Scenario 'drag' -Group 'drag' -Status 'error' -Notes $_.Exception.Message
    }
    finally {
        if ($null -ne $session) { $session.Dispose() }
        $null = Close-BenchProfile -Path $profile
    }
}

# Resize/split scenario owns one profile and releases it through the shared
# validated cleanup path in finally.
function Invoke-ResizeSplitScenario {
    $fixtures = Get-FixtureMap
    $fixture = $fixtures['mixed-100kb.md']
    $profile = Get-NewProfile
    $copyPath = Join-Path $profile 'doc.md'
    Copy-Item -LiteralPath ([string]$fixture.path) -Destination $copyPath -Force
    $session = $null
     try {
        $opened = Open-BenchSession -ArgumentsText ('"' + $copyPath + '"') -Profile $profile
        $session = $opened.Session
        $window = Wait-DocumentWindow -Session $session -TitleFragment 'doc.md' -TimeoutMs 120000
        $null = Wait-UiaElementByName -Session $session -Name 'Live rendered view' -TimeoutMs 120000
        Start-Sleep -Milliseconds 400
        $window = $session.SelectMainWindow()
        $beforeHash = Get-WindowFrameHash -Session $session
        $sent = [GMarkBench.DesktopSession]::NowMs()
        [void]$session.Resize(100, 100, 1300, 900)
        $deadline = [DateTime]::UtcNow.AddSeconds(3)
        $changed = $null
        $lastHash = $beforeHash
        while ([DateTime]::UtcNow -lt $deadline) {
            $hash = Get-WindowFrameHash -Session $session
            if ($null -ne $hash -and $hash -ne $lastHash) {
                if ($null -eq $changed) { $changed = [GMarkBench.DesktopSession]::NowMs() - $sent }
                $lastHash = $hash
                Start-Sleep -Milliseconds 200
                $after = Get-WindowFrameHash -Session $session
                if ($after -eq $lastHash) { break }
            }
            Start-Sleep -Milliseconds 15
        }
        $newWindow = $session.SelectMainWindow()
        Add-BenchSample -Scenario 'resize_split' -Group 'window_resize' -Fixture 'mixed-100kb.md' -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Location 'resize_noactivate' -Status $(if ($null -ne $changed) { 'ok' } else { 'timeout' }) -Boundary 'SetWindowPos SWP_NOACTIVATE to PrintWindow hash change; not compositor present' -Metrics @{
            first_change_ms = if ($null -ne $changed) { [Math]::Round($changed, 3) } else { $null }
            new_client_width = [int]$newWindow.ClientWidth
            new_client_height = [int]$newWindow.ClientHeight
            new_window_width = [int]($newWindow.Right - $newWindow.Left)
            new_window_height = [int]($newWindow.Bottom - $newWindow.Top)
        }
        $splitSwitch = Set-DocMode -Session $session -TargetMode 'Split'
        Add-BenchSample -Scenario 'resize_split' -Group 'mode_split_prepare' -Fixture 'mixed-100kb.md' -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Status $(if ($splitSwitch.ok) { 'ok' } else { 'failed' }) -Metrics @{ poll_ms = $splitSwitch.ms }
        if ($splitSwitch.ok) {
            [void](Save-WindowPng -Session $session -Path (Join-Path $script:ScreenshotDirectory 'split-before-resize.png'))
            $beforeHash = Get-WindowFrameHash -Session $session
            $sent = [GMarkBench.DesktopSession]::NowMs()
            [void]$session.Resize(100, 100, 1100, 850)
            $changed = $null
            $deadline = [DateTime]::UtcNow.AddSeconds(3)
            $lastHash = $beforeHash
            while ([DateTime]::UtcNow -lt $deadline) {
                $hash = Get-WindowFrameHash -Session $session
                if ($null -ne $hash -and $hash -ne $lastHash) {
                    if ($null -eq $changed) { $changed = [GMarkBench.DesktopSession]::NowMs() - $sent }
                    $lastHash = $hash
                    Start-Sleep -Milliseconds 200
                    if ((Get-WindowFrameHash -Session $session) -eq $lastHash) { break }
                }
                Start-Sleep -Milliseconds 15
            }
            $win = $session.SelectMainWindow()
            [void](Save-WindowPng -Session $session -Path (Join-Path $script:ScreenshotDirectory 'split-after-resize.png'))
            Add-BenchSample -Scenario 'resize_split' -Group 'split_resize' -Fixture 'mixed-100kb.md' -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Location 'resize_split_panes' -Status $(if ($null -ne $changed) { 'ok' } else { 'timeout' }) -Boundary 'SetWindowPos SWP_NOACTIVATE to PrintWindow hash change in Split mode' -Metrics @{
                first_change_ms = if ($null -ne $changed) { [Math]::Round($changed, 3) } else { $null }
                new_client_width = [int]$win.ClientWidth
                new_client_height = [int]$win.ClientHeight
                edit_nodes = @(Find-UiaElementsByName -Hwnd $win.Hwnd -Name 'Live rendered view').Count
            }
        }
        $closed = Close-BenchSession -Session $session -Dirty $false -TimeoutMs 5000
        Add-BenchSample -Scenario 'resize_split' -Group 'resize_close' -Fixture 'mixed-100kb.md' -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Status $(if ($closed.graceful) { 'ok' } else { 'failed' }) -Metrics @{ close_ms = $closed.close_ms; graceful_close = $closed.graceful }
    }
    catch {
        Add-BenchSample -Scenario 'resize_split' -Group 'resize_split' -Status 'error' -Notes $_.Exception.Message
    }
    finally {
        if ($null -ne $session) { $session.Dispose() }
        $null = Close-BenchProfile -Path $profile
    }
}

# Paged scenario owns one profile per fixture and releases it through the shared
# validated cleanup path in finally, including launch failures.
function Invoke-PagedScenario {
    $fixtures = Get-FixtureMap
    $order = @('mixed-100mb.md')
    if ($IncludeGigabyte) { $order += 'mixed-1gb.md' }
    foreach ($name in $order) {
        if (-not $fixtures.ContainsKey($name)) { continue }
        if ($FixtureFilter.Count -gt 0 -and $FixtureFilter -notcontains $name) { continue }
        $fixture = $fixtures[$name]
        $profile = Get-NewProfile
        $argsText = '"' + [string]$fixture.path + '"'
        $session = $null
         try {
            $opened = Open-BenchSession -ArgumentsText $argsText -Profile $profile
            $session = $opened.Session
            $null = $session.WaitForWindow(30000, $true)
            $window = Wait-DocumentWindow -Session $session -TitleFragment $name -TimeoutMs 300000
            if ($null -eq $window) { throw 'paged document window timeout' }
            $readyWindow = Wait-UiaElementByName -Session $session -Name 'Source editor' -TimeoutMs 300000
            if ($null -eq $readyWindow) { throw 'paged Source editor accessibility timeout' }
            $readyMs = [Math]::Round([GMarkBench.DesktopSession]::NowMs() - $session.LaunchMs, 3)
            $trace = @(Get-ParsedTraceEvents -Session $session)
            $openPlan = $null
            foreach ($event in $trace) { if ($event.Event -eq 'document_open_plan') { $openPlan = $event } }
            $metrics = Get-SessionMetrics -Session $session
            Add-BenchSample -Scenario 'paged' -Group "paged_open:$name" -Fixture $name -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Location 'launch_to_accessible_source' -Status $(if ($null -ne $openPlan) { 'ok' } else { 'failed' }) -Boundary 'CreateProcess to accessible Source editor; open_plan trace records internal probe elapsed and backend' -Notes $(if ($null -ne $openPlan) { "backend=$($openPlan.DocumentBackend);reason=$($openPlan.OpenReason);format=$($openPlan.DocumentFormat)" } else { 'no open_plan' }) -Metrics @{
                accessible_ready_ms = $readyMs
                rss_bytes = $metrics.rss_bytes
                private_bytes = $metrics.private_bytes
                handles = $metrics.handles
                threads = $metrics.threads
                open_plan_elapsed_ms = if ($null -ne $openPlan) { [Math]::Round($openPlan.ElapsedUs / 1000.0, 3) } else { $null }
                open_plan_host_ms = if ($null -ne $openPlan) { [Math]::Round($openPlan.HostMs - $session.LaunchMs, 3) } else { $null }
                open_plan_source_bytes = if ($null -ne $openPlan) { [long]$openPlan.SourceBytes } else { 0 }
            }
            if ($name -eq 'mixed-100mb.md') {
                # Paged Source has no typing_to_gpui_text_paint trace in the baseline;
                # observe a small edit through the next changed PrintWindow frame.
                Start-Sleep -Milliseconds 500
                $window = $session.SelectMainWindow()
                [void]$session.PostClick([int]($window.ClientWidth * 0.3), [int]($window.ClientHeight * 0.3), $true)
                Start-Sleep -Milliseconds 150
                $before = Get-WindowFrameHash -Session $session
                $sent = [GMarkBench.DesktopSession]::NowMs()
                [void]$session.PostText('xyz')
                $firstChange = $null
                $deadline = [DateTime]::UtcNow.AddSeconds(5)
                $lastHash = $before
                while ([DateTime]::UtcNow -lt $deadline) {
                    $hash = Get-WindowFrameHash -Session $session
                    if ($null -ne $hash -and $hash -ne $lastHash) { $firstChange = [GMarkBench.DesktopSession]::NowMs() - $sent; break }
                    Start-Sleep -Milliseconds 15
                }
                Add-BenchSample -Scenario 'paged' -Group 'paged_typing_frame' -Fixture $name -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Location 'source_edit_batch' -Status $(if ($null -ne $firstChange) { 'ok' } else { 'timeout' }) -Boundary '3-char batch post to next changed PrintWindow frame hash; no GPUI input trace in paged Source' -Metrics @{ first_change_ms = if ($null -ne $firstChange) { [Math]::Round($firstChange, 3) } else { $null } }
                $closed = Close-BenchSession -Session $session -Dirty $true -Action 'Discard' -TimeoutMs 3000
            }
            else {
                $closed = Close-BenchSession -Session $session -Dirty $false -TimeoutMs 5000
            }
            Add-BenchSample -Scenario 'paged' -Group "paged_close:$name" -Fixture $name -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Status $(if ($closed.graceful) { 'ok' } else { 'failed' }) -Metrics @{ close_ms = $closed.close_ms; graceful_close = $closed.graceful }
        }
        catch {
            Add-BenchSample -Scenario 'paged' -Group "paged:$name" -Fixture $name -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Status 'error' -Notes $_.Exception.Message
        }
        finally {
            if ($null -ne $session) { $session.Dispose() }
            $null = Close-BenchProfile -Path $profile
        }
    }
}

# Tabs scenario owns one profile including its seeded session files; validated
# cleanup runs in finally and also covers failures during setup.
function Invoke-TabsScenario {
    $fixtures = Get-FixtureMap
    $fixture = $fixtures['mixed-10kb.md']
    $profile = Get-NewProfile
    $configDir = Join-Path $profile 'config'
    $stateDir = Join-Path $profile 'state'
    New-Item -ItemType Directory -Path $configDir -ErrorAction Stop | Out-Null
    New-Item -ItemType Directory -Path $stateDir -ErrorAction Stop | Out-Null
    $docA = Join-Path $profile 'alpha.md'
    $docB = Join-Path $profile 'beta.md'
    Copy-Item -LiteralPath ([string]$fixture.path) -Destination $docA -Force
    Copy-Item -LiteralPath ([string]$fixture.path) -Destination $docB -Force
    $configText = "[updates]`nauto_check = false`n[theme]`nappearance = `"dark`"`n[startup]`nopen = `"last_opened_file`"`n"
    [IO.File]::WriteAllText((Join-Path $configDir 'config.toml'), $configText, [Text.UTF8Encoding]::new($false))
    $sessionJson = [ordered]@{
        version = 1
        tabs = @(
            [ordered]@{ path = $docA },
            [ordered]@{ path = $docB }
        )
        active_index = 0
    } | ConvertTo-Json -Depth 5
    [IO.File]::WriteAllText((Join-Path $stateDir 'workspace-session.json'), $sessionJson, [Text.UTF8Encoding]::new($false))
    $session = $null
     try {
        $opened = Open-BenchSession -ArgumentsText '' -Profile $profile
        $session = $opened.Session
        $window = Wait-DocumentWindow -Session $session -TitleFragment 'alpha.md' -TimeoutMs 30000
        if ($null -eq $window) { $window = Wait-DocumentWindow -Session $session -TitleFragment 'gmark' -TimeoutMs 5000 }
        $readyWindow = Wait-UiaElementByName -Session $session -Name 'alpha.md' -TimeoutMs 30000
        if ($null -eq $readyWindow) { throw 'workspace session did not restore alpha tab' }
        Start-Sleep -Milliseconds 500
        $window = $session.SelectMainWindow()
        $names = @(Get-UiaNamesFast $window.Hwnd)
        # AccessKit exposes only the active tab; the two restored files are also
        # visible in the tab bar screenshot and each has its own open_plan trace.
        $openPlans = @(Get-ParsedTraceEvents -Session $session | Where-Object { $_.Event -eq 'document_open_plan' })
        $hasBoth = $openPlans.Count -ge 2
        [void](Save-WindowPng -Session $session -Path (Join-Path $script:ScreenshotDirectory 'tabs-restore.png'))
        Add-BenchSample -Scenario 'tabs' -Group 'tabs_restore' -Fixture 'mixed-10kb.md' -Status $(if ($hasBoth) { 'ok' } else { 'failed' }) -Boundary 'two restored document_open_plan traces + tab bar screenshot; UIA exposes only active tab' -Notes ("active_tabs=" + (($names | Where-Object { $_ -match 'alpha\.md|beta\.md' }) -join ',') + "; open_plans=$($openPlans.Count)") -Metrics @{ open_plan_count = $openPlans.Count; active_tab_count = @($names | Where-Object { $_ -match 'alpha\.md|beta\.md' }).Count }
        if ($hasBoth) {
            for ($sample = 1; $sample -le 5; $sample++) {
                $target = if ($sample % 2 -eq 1) { 'beta.md' } else { 'alpha.md' }
                $tabX = if ($target -eq 'beta.md') { 280 } else { 90 }
                $tabY = 79
                $sent = [GMarkBench.DesktopSession]::NowMs()
                [void]$session.PostClick($tabX, $tabY, $true)
                $observed = $false
                $deadline = [DateTime]::UtcNow.AddSeconds(3)
                while ([DateTime]::UtcNow -lt $deadline) {
                    # AccessKit exposes only the active tab as a TabItem, so its name
                    # appearing is the observable active-tab switch (window title is stale).
                    $active = Find-UiaElement -Hwnd $window.Hwnd -Name $target
                    if ($null -ne $active) { $observed = $true; break }
                    Start-Sleep -Milliseconds 2
                }
                $elapsed = [Math]::Round([GMarkBench.DesktopSession]::NowMs() - $sent, 3)
                if ($sample -eq 1) {
                    [void](Save-WindowPng -Session $session -Path (Join-Path $script:ScreenshotDirectory 'tabs-after-switch.png'))
                }
                $titleAfter = $session.GetWindow().Title
                Add-BenchSample -Scenario 'tabs' -Group 'tab_switch' -Fixture 'mixed-10kb.md' -Status $(if ($observed) { 'ok' } else { 'failed' }) -Boundary 'mouse click on tab bar to UIA active TabItem name change; external poll, not frame present' -Notes "route=mouse_click; window_title_after=$titleAfter" -Metrics @{ poll_ms = $elapsed; sample_index = $sample }
            }
        }
        $closed = Close-BenchSession -Session $session -Dirty $false -TimeoutMs 5000
        Add-BenchSample -Scenario 'tabs' -Group 'tabs_close' -Fixture 'mixed-10kb.md' -Status $(if ($closed.graceful) { 'ok' } else { 'failed' }) -Metrics @{ close_ms = $closed.close_ms; graceful_close = $closed.graceful }
    }
    catch {
        Add-BenchSample -Scenario 'tabs' -Group 'tabs' -Status 'error' -Notes $_.Exception.Message
    }
    finally {
        if ($null -ne $session) { $session.Dispose() }
        $null = Close-BenchProfile -Path $profile
    }
}

# Multi-pane scenario owns one profile and releases it through the shared
# validated cleanup path in finally.
function Invoke-MultipaneScenario {
    $fixtures = Get-FixtureMap
    $fixture = $fixtures['mixed-10kb.md']
    $profile = Get-NewProfile
    $copyPath = Join-Path $profile 'doc.md'
    Copy-Item -LiteralPath ([string]$fixture.path) -Destination $copyPath -Force
    $session = $null
     try {
        $opened = Open-BenchSession -ArgumentsText ('"' + $copyPath + '"') -Profile $profile
        $session = $opened.Session
        $window = Wait-DocumentWindow -Session $session -TitleFragment 'doc.md' -TimeoutMs 120000
        $null = Wait-UiaElementByName -Session $session -Name 'Live rendered view' -TimeoutMs 120000
        Start-Sleep -Milliseconds 300
        $window = $session.SelectMainWindow()
        # Prefer accessible View > Split Right menu targets; keep verified legacy
        # baseline and calibrated candidate coordinate fallbacks so both old and
        # new builds remain repeatable. Every strategy is checked by edit nodes
        # and frame change before acceptance; wrong menu rows are escaped cleanly.
        $splitStrategy = ''
        $splitChanged = $false
        $sharedViewsVisible = $false
        $editNodes = @()
        $modeBefore = ''
        $modeAfter = ''
        $liveLabels = @('Live','实时编辑')
        foreach ($attempt in @('uia_menu_target','legacy_baseline_coords','calibrated_candidate_coords')) {
            $window = $session.SelectMainWindow()
            if ($null -eq $window) { continue }
            $modeBefore = Get-DocumentStatus -Hwnd $window.Hwnd
            if ($attempt -ne 'uia_menu_target' -and -not [string]::IsNullOrWhiteSpace($modeBefore) -and $liveLabels -notcontains $modeBefore) {
                $null = Set-DocMode -Session $session -TargetMode 'Live'
                Start-Sleep -Milliseconds 350
                $window = $session.SelectMainWindow()
                if ($null -eq $window) { continue }
                $modeBefore = Get-DocumentStatus -Hwnd $window.Hwnd
            }
            $attemptBeforeHash = Get-WindowFrameHash -Session $session
            if ($attempt -eq 'uia_menu_target') {
                if ($null -eq (Invoke-SplitRightMenuAttempt -Session $session)) { continue }
            }
            elseif ($attempt -eq 'legacy_baseline_coords') {
                [void]$session.PostClick(270, 27, $true)
                Start-Sleep -Milliseconds 250
                [void]$session.PostClick(289, 165, $true)
                Start-Sleep -Milliseconds 1200
            }
            else {
                [void]$session.PostClick(277, 27, $true)
                Start-Sleep -Milliseconds 250
                [void]$session.PostClick(300, 210, $true)
                Start-Sleep -Milliseconds 1200
            }
            $window = $session.SelectMainWindow()
            if ($null -eq $window) { continue }
            $modeAfter = Get-DocumentStatus -Hwnd $window.Hwnd
            $editNodes = @(Find-UiaElementsByName -Hwnd $window.Hwnd -Name 'Live rendered view')
            $uiaNamesAfterSplit = @(Get-UiaNamesFast $window.Hwnd)
            $sharedViewsVisible = @($uiaNamesAfterSplit | Where-Object { $_ -match '共享文档|Shared document|个视图|\bviews\b' }).Count -gt 0
            $afterSplitHash = Get-WindowFrameHash -Session $session
            $frameChanged = ($null -ne $attemptBeforeHash) -and ($null -ne $afterSplitHash) -and ($attemptBeforeHash -ne $afterSplitHash)
            $modeStable = [string]::IsNullOrWhiteSpace($modeAfter) -or [string]::IsNullOrWhiteSpace($modeBefore) -or ($modeAfter -eq $modeBefore)
            $splitEvidence = ($editNodes.Count -ge 1) -or $sharedViewsVisible -or ($attempt -eq 'uia_menu_target' -and $modeStable)
            $splitChanged = $frameChanged -and $modeStable -and $splitEvidence
            if ($splitChanged) { $splitStrategy = $attempt; break }
            [void]$session.PostKeyTap(27, 1)
            Start-Sleep -Milliseconds 250
            [void]$session.PostKeyTap(27, 1)
            Start-Sleep -Milliseconds 350
            # A wrong fallback row can toggle Live to Source; restore Live before
            # trying the next strategy so the final pane remains measurable.
            if (-not [string]::IsNullOrWhiteSpace($modeAfter) -and $liveLabels -notcontains $modeAfter) {
                $null = Set-DocMode -Session $session -TargetMode 'Live'
                Start-Sleep -Milliseconds 350
            }
            $editNodes = @()
        }
        if (-not $splitChanged) {
            $window = $session.SelectMainWindow()
            if ($null -ne $window) {
                $editNodes = @(Find-UiaElementsByName -Hwnd $window.Hwnd -Name 'Live rendered view')
                $uiaNamesAfterSplit = @(Get-UiaNamesFast $window.Hwnd)
                $sharedViewsVisible = @($uiaNamesAfterSplit | Where-Object { $_ -match '共享文档|Shared document|个视图|\bviews\b' }).Count -gt 0
            }
        }
        [void](Save-WindowPng -Session $session -Path (Join-Path $script:ScreenshotDirectory 'multipane-after-split.png'))
        Start-Sleep -Milliseconds 200
        $leftBefore = Get-WindowCropHash -Session $session -XFrac0 0.0 -XFrac1 0.49
        $rightBefore = Get-WindowCropHash -Session $session -XFrac0 0.51 -XFrac1 1.0
        Add-BenchSample -Scenario 'multipane' -Group 'split_right' -Fixture 'mixed-10kb.md' -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Status $(if ($splitChanged) { 'ok' } else { 'failed' }) -Boundary 'accessible View > Split Right target first, then verified legacy/current coordinate fallbacks; UIA edit nodes/shared status + mode stability + frame hash change + screenshot' -Notes ("strategy=" + $splitStrategy + "; edit_nodes=" + $editNodes.Count + "; shared_views_visible=" + $sharedViewsVisible + "; mode=" + $modeBefore + "->" + $modeAfter) -Metrics @{ edit_nodes = $editNodes.Count; split_frame_changed = [bool]$splitChanged; shared_views_visible = [bool]$sharedViewsVisible }
        $rightX = [int]($window.ClientWidth * 0.72)
        $rightY = [int]($window.ClientHeight * 0.3)
        [void]$session.PostClick($rightX, $rightY, $true)
        Start-Sleep -Milliseconds 250
        $traceStart = $session.TraceCount
        $sent = $session.PostText('z')
        $wait = Wait-TypingTrace -Session $session -SentHostMs $sent -TraceStart $traceStart -TimeoutMs 6000
        Start-Sleep -Milliseconds 300
        $leftAfter = Get-WindowCropHash -Session $session -XFrac0 0.0 -XFrac1 0.49
        $rightAfter = Get-WindowCropHash -Session $session -XFrac0 0.51 -XFrac1 1.0
        $leftChanged = ($null -ne $leftBefore) -and ($leftBefore -ne $leftAfter)
        $rightChanged = ($null -ne $rightBefore) -and ($rightBefore -ne $rightAfter)
        [void](Save-WindowPng -Session $session -Path (Join-Path $script:ScreenshotDirectory 'multipane-after-edit.png'))
        Add-BenchSample -Scenario 'multipane' -Group 'multipane_edit' -Fixture 'mixed-10kb.md' -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Location 'right_pane' -Status $(if ($wait.found -and $leftChanged -and $rightChanged) { 'ok' } else { 'failed' }) -Boundary 'posted text in second pane to GPUI text paint trace; both visible pane regions checked by PrintWindow crop hashes' -Metrics @{
            trace_found = $wait.found
            elapsed_ms = $wait.elapsed_ms
            host_roundtrip_ms = $wait.host_roundtrip_ms
            left_half_changed = $leftChanged
            right_half_changed = $rightChanged
            edit_node_count = $editNodes.Count
        }
        $closed = Close-BenchSession -Session $session -Dirty $true -Action 'Discard' -TimeoutMs 3000
        Add-BenchSample -Scenario 'multipane' -Group 'multipane_close' -Fixture 'mixed-10kb.md' -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Status $(if ($closed.graceful) { 'ok' } else { 'failed' }) -Metrics @{ close_ms = $closed.close_ms; graceful_close = $closed.graceful }
    }
    catch {
        Add-BenchSample -Scenario 'multipane' -Group 'multipane' -Status 'error' -Notes $_.Exception.Message
    }
    finally {
        if ($null -ne $session) { $session.Dispose() }
        $null = Close-BenchProfile -Path $profile
    }
}

# Reclaim scenario reuses one owned profile across its cycles; sessions are
# disposed per cycle and the profile is released once after the loop or abort.
function Invoke-ReclaimScenario {
    $fixtures = Get-FixtureMap
    $fixture = $fixtures['mixed-1mb.md']
    $samples = 3
    $profile = Get-NewProfile
    for ($i = 1; $i -le $samples; $i++) {
        $copyPath = Join-Path $profile ("doc-$i.md")
        Copy-Item -LiteralPath ([string]$fixture.path) -Destination $copyPath -Force
        $session = $null
         try {
            $opened = Open-BenchSession -ArgumentsText ('"' + $copyPath + '"') -Profile $profile
            $session = $opened.Session
            $null = Wait-DocumentWindow -Session $session -TitleFragment ("doc-$i.md") -TimeoutMs 120000
            $ready = Wait-UiaElementByName -Session $session -Name 'Live rendered view' -TimeoutMs 120000
            $rssReady = (Get-SessionMetrics -Session $session).rss_bytes
            $closed = Close-BenchSession -Session $session -Dirty $false -TimeoutMs 5000
            $processGone = $session.IsExited
            Add-BenchSample -Scenario 'reclaim' -Group 'open_close_process' -Fixture 'mixed-1mb.md' -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Location 'repeat_open_close' -Status $(if ($null -ne $ready -and $closed.graceful -and $processGone) { 'ok' } else { 'failed' }) -Boundary 'process RSS at accessible view and WM_CLOSE exit; in-app cache release after closing tab not instrumented' -Metrics @{
                rss_at_ready_bytes = [long]$rssReady
                close_ms = $closed.close_ms
                graceful_close = $closed.graceful
                process_exited = [bool]$processGone
                cycle = $i
            }
        }
        catch {
            Add-BenchSample -Scenario 'reclaim' -Group 'open_close_process' -Fixture 'mixed-1mb.md' -Status 'error' -Notes $_.Exception.Message
        }
        finally { if ($null -ne $session) { $session.Dispose() } }
    }
    $null = Close-BenchProfile -Path $profile
}

# Ordinary alternating long/short paragraph typing uses the same public GPUI
# paint trace as mixed typing but a dedicated non-rich fixture and calibrated
# GoToLine target lines so prose is never represented by tables/headings.
function Invoke-TypingPlainScenario {
    $fixtures = Get-FixtureMap
    $order = @('plain-1k-lines.md','plain-100k-lines.md')
    foreach ($name in $order) {
        if (-not $fixtures.ContainsKey($name)) {
            if ($Only -notcontains 'all') { throw "Plain fixture missing: $name; regenerate fixtures with generate_editor_fixtures.py" }
            continue
        }
        if ($FixtureFilter.Count -gt 0 -and $FixtureFilter -notcontains $name) { continue }
        $fixture = $fixtures[$name]
        $spec = Get-PlainTargetSpec -Name $name -FixtureEntry $fixture
        $profile = Get-NewProfile
        $copyPath = Join-Path $profile 'doc.md'
        Copy-Item -LiteralPath ([string]$fixture.path) -Destination $copyPath -Force
        $session = $null
        try {
            $opened = Open-BenchSession -ArgumentsText ('"' + $copyPath + '"') -Profile $profile
            $session = $opened.Session
            $window = Wait-DocumentWindow -Session $session -TitleFragment 'doc.md' -TimeoutMs 120000
            if ($null -eq $window) { throw 'document window did not appear' }
            $ready = Wait-UiaElementByName -Session $session -Name 'Live rendered view' -TimeoutMs 120000
            if ($null -eq $ready) { throw 'Live rendered view did not become accessible' }
            $settleMs = Wait-AppQuiet -Session $session -MaxWaitMs 60000
            Add-BenchSample -Scenario 'typing_plain' -Group "typing_plain_settle:$name" -Fixture $name -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Location 'quiet_before_input' -Status 'ok' -Boundary 'poll process CPU every 500ms until 4 consecutive low-CPU samples; avoids queueing input behind startup work' -Metrics @{ settle_ms = $settleMs }
            $count = [Math]::Max(1, $PlainTypingSamples)
            foreach ($loc in @('head','mid','end')) {
                if ($loc -ne 'head' -and $TypingLocations -notcontains $loc) { continue }
                $targetLine = [int]$spec.targets[$loc]
                $group = "typing_plain_live_$loc`:$name"
                $focus = Focus-PlainTargetLine -Session $session -TargetLine $targetLine -Location $loc -TimeoutMs 20000
                $observedLine = if ($null -ne $focus.observed) { [int]$focus.observed.line } else { $null }
                if (-not $focus.ok) {
                    Add-BenchSample -Scenario 'typing_plain' -Group $group -Fixture $name -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Location "plain_$loc" -Status 'failed' -Notes ("reading position not verified: " + $focus.reason + "; target_line=$targetLine; observed_line=$observedLine")
                    continue
                }
                $okCount = Measure-TypingSequence -Session $session -Scenario 'typing_plain' -Group $group -Fixture $name -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Location "plain_$loc" -Count $count -PerSampleTimeoutMs $TypingTimeoutMs -FixedSampleCount
                Add-BenchSample -Scenario 'typing_plain' -Group $group -Fixture $name -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Location "plain_${loc}_completed" -Status 'meta' -Boundary 'summary count only; exact reading position is verified by proof_plain saved target-line marker readback' -Notes ("target_line=$targetLine; caret_line=$observedLine; fraction=$($focus.fraction); proof=$($focus.reason)") -Metrics @{ completed_samples = $okCount; requested_samples = $count; target_line = $targetLine; caret_line_observed = $observedLine; caret_verified = [bool]$focus.verified; click_fraction = [double]$focus.fraction }
            }
            $closed = Close-BenchSession -Session $session -Dirty $true -Action 'Discard' -TimeoutMs 3000
            Add-BenchSample -Scenario 'typing_plain' -Group "typing_plain_close:$name" -Fixture $name -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Location 'close_discard' -Status $(if ($closed.graceful) { 'ok' } else { 'failed' }) -Metrics @{ close_ms = $closed.close_ms; graceful_close = $closed.graceful }
        }
        catch {
            Add-BenchSample -Scenario 'typing_plain' -Group "typing_plain:$name" -Fixture $name -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Status 'error' -Notes $_.Exception.Message
        }
        finally {
            if ($null -ne $session) { $session.Dispose() }
            $null = Close-BenchProfile -Path $profile
        }
    }
}

# Exact target-line marker proof: save the isolated copy through the real Save
# control and require the unique marker to land only on the intended source line.
function Invoke-ProofPlainScenario {
    $fixtures = Get-FixtureMap
    $order = @('plain-1k-lines.md','plain-100k-lines.md')
    foreach ($name in $order) {
        if (-not $fixtures.ContainsKey($name)) {
            if ($Only -notcontains 'all') { throw "Plain fixture missing: $name; regenerate fixtures with generate_editor_fixtures.py" }
            continue
        }
        if ($FixtureFilter.Count -gt 0 -and $FixtureFilter -notcontains $name) { continue }
        $fixture = $fixtures[$name]
        $spec = Get-PlainTargetSpec -Name $name -FixtureEntry $fixture
        $slug = $name -replace '\.md$', ''
        $profile = Get-NewProfile
        $copyPath = Join-Path $profile 'doc.md'
        Copy-Item -LiteralPath ([string]$fixture.path) -Destination $copyPath -Force
        $session = $null
        try {
            $opened = Open-BenchSession -ArgumentsText ('"' + $copyPath + '"') -Profile $profile
            $session = $opened.Session
            $window = Wait-DocumentWindow -Session $session -TitleFragment 'doc.md' -TimeoutMs 120000
            if ($null -eq $window) { throw 'proof plain document window did not appear' }
            $ready = Wait-UiaElementByName -Session $session -Name 'Live rendered view' -TimeoutMs 120000
            if ($null -eq $ready) { throw 'proof plain Live rendered view not ready' }
            $null = Wait-AppQuiet -Session $session -MaxWaitMs 60000
            foreach ($loc in @('head','mid','end')) {
                $targetLine = [int]$spec.targets[$loc]
                $marker = 'PB14' + $loc.ToUpperInvariant() + 'T'
                $group = "proof_plain_insert:${name}:$loc"
                $focus = Focus-PlainTargetLine -Session $session -TargetLine $targetLine -Location $loc -TimeoutMs 20000
                $observedLine = if ($null -ne $focus.observed) { [int]$focus.observed.line } else { $null }
                if (-not $focus.ok) {
                    Add-BenchSample -Scenario 'proof_plain' -Group $group -Fixture $name -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Location $loc -Status 'failed' -Notes "reading position not verified: $($focus.reason); target_line=$targetLine; observed_line=$observedLine"
                    continue
                }
                $beforeText = [IO.File]::ReadAllText($copyPath)
                $beforeLines = @($beforeText -split "`n")
                $lineCountBefore = $beforeLines.Count
                $targetBefore = if ($targetLine -le $beforeLines.Count) { [string]$beforeLines[$targetLine - 1] } else { '' }
                $markerBefore = ([regex]::Matches($beforeText, [regex]::Escape($marker))).Count
                $beforeHash = Get-WindowFrameHash -Session $session
                $beforePng = Join-Path $script:ScreenshotDirectory ("proof-plain-$slug-$loc-before.png")
                [void](Save-WindowPng -Session $session -Path $beforePng)
                $traceStart = $session.TraceCount
                $sent = $session.PostText($marker)
                $wait = Wait-TypingTrace -Session $session -SentHostMs $sent -TraceStart $traceStart -TimeoutMs $TypingTimeoutMs
                if (-not $wait.found) {
                    Add-BenchSample -Scenario 'proof_plain' -Group $group -Fixture $name -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Location $loc -Status 'timeout' -Notes "no typing_to_gpui_text_paint trace within ${TypingTimeoutMs}ms; target_line=$targetLine"
                    continue
                }
                Start-Sleep -Milliseconds 120
                $afterPng = Join-Path $script:ScreenshotDirectory ("proof-plain-$slug-$loc-after.png")
                [void](Save-WindowPng -Session $session -Path $afterPng)
                $afterHash = Get-WindowFrameHash -Session $session
                $frameChanged = ($null -ne $beforeHash) -and ($null -ne $afterHash) -and ($beforeHash -ne $afterHash)
                $window = $session.SelectMainWindow()
                $saveEl = Find-UiaElement -Hwnd $window.Hwnd -Name 'Save'
                $saveClicked = if ($null -ne $saveEl) { Invoke-UiaButton -Element $saveEl } else { $false }
                $markerAfter = $markerBefore
                $targetAfter = $targetBefore
                $targetMarkerCount = 0
                $lineCountAfter = $lineCountBefore
                $readback = $false
                $deadline = [DateTime]::UtcNow.AddMilliseconds(6000)
                while ([DateTime]::UtcNow -lt $deadline) {
                    try {
                        $afterText = [IO.File]::ReadAllText($copyPath)
                        $afterLines = @($afterText -split "`n")
                        $lineCountAfter = $afterLines.Count
                        $targetAfter = if ($targetLine -le $afterLines.Count) { [string]$afterLines[$targetLine - 1] } else { '' }
                        $markerAfter = ([regex]::Matches($afterText, [regex]::Escape($marker))).Count
                        $targetMarkerCount = ([regex]::Matches($targetAfter, [regex]::Escape($marker))).Count
                        if ($targetMarkerCount -gt 0 -and $markerAfter -gt $markerBefore) { $readback = $true; break }
                    } catch { }
                    Start-Sleep -Milliseconds 80
                }
                $targetMarkerCount = ([regex]::Matches($targetAfter, [regex]::Escape($marker))).Count
                $offTarget = [Math]::Max(0, $markerAfter - $targetMarkerCount)
                $lineCountUnchanged = ($lineCountAfter -eq $lineCountBefore)
                $markerOnTarget = ($targetMarkerCount -gt 0)
                $positionVerified = ($null -ne $observedLine -and $observedLine -eq $targetLine)
                $markerLineObserved = $null
                try {
                    $finalLines = @(([IO.File]::ReadAllText($copyPath)) -split "`n")
                    for ($li = 0; $li -lt $finalLines.Count; $li++) {
                        if ($finalLines[$li].Contains($marker)) { $markerLineObserved = $li + 1; break }
                    }
                } catch { }
                $proofOk = $wait.found -and $frameChanged -and $saveClicked -and $readback -and $markerOnTarget -and ($offTarget -eq 0) -and $lineCountUnchanged -and ($null -eq $markerLineObserved -or $markerLineObserved -eq $targetLine)
                $savedPng = Join-Path $script:ScreenshotDirectory ("proof-plain-$slug-$loc-saved.png")
                [void](Save-WindowPng -Session $session -Path $savedPng)
                Add-BenchSample -Scenario 'proof_plain' -Group $group -Fixture $name -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Location $loc -Status $(if ($proofOk) { 'ok' } else { 'failed' }) -Boundary 'posted marker to GPUI text paint trace; calibrated GoToLine click; saved isolated copy target-line marker readback; screenshots retained' -Notes ("target_line=$targetLine; observed_caret_line=$observedLine; marker_line_observed=$markerLineObserved; marker=$marker") -Metrics @{
                    trace_found = $wait.found
                    elapsed_ms = $wait.elapsed_ms
                    host_roundtrip_ms = $wait.host_roundtrip_ms
                    frame_changed = $frameChanged
                    save_clicked = $saveClicked
                    target_line = $targetLine
                    observed_caret_line = $observedLine
                    position_verified = $positionVerified
                    marker_line_observed = $markerLineObserved
                    marker_before = $markerBefore
                    marker_after = $markerAfter
                    target_marker_count = $targetMarkerCount
                    marker_on_target_line = $markerOnTarget
                    off_target_marker_count = $offTarget
                    line_count_before = $lineCountBefore
                    line_count_after = $lineCountAfter
                    line_count_unchanged = $lineCountUnchanged
                    inserted_readback = $readback
                    target_line_before = $targetBefore.Substring(0, [Math]::Min(240, $targetBefore.Length))
                    target_line_after = $targetAfter.Substring(0, [Math]::Min(240, $targetAfter.Length))
                    screenshot_before = [IO.Path]::GetFileName($beforePng)
                    screenshot_after = [IO.Path]::GetFileName($afterPng)
                    screenshot_saved = [IO.Path]::GetFileName($savedPng)
                }
            }
            $closed = Close-BenchSession -Session $session -Dirty $false -TimeoutMs 5000
            Add-BenchSample -Scenario 'proof_plain' -Group "proof_plain_close:$name" -Fixture $name -FixtureBytes ([long]$fixture.size_bytes) -FixtureLines ([long]$fixture.lines) -Location 'close_saved_copy' -Status $(if ($closed.graceful) { 'ok' } else { 'failed' }) -Boundary 'normal WM_CLOSE after saved plain proof copy; process exit observed externally' -Metrics @{ close_ms = $closed.close_ms; window_closed_ms = $closed.window_closed_ms; process_exit_ms = $closed.process_exit_ms; graceful_close = $closed.graceful; process_exited = $closed.process_exited }
        }
        catch {
            Add-BenchSample -Scenario 'proof_plain' -Group "proof_plain:$name" -Fixture $name -Status 'error' -Notes $_.Exception.Message
        }
        finally {
            if ($null -ne $session) { $session.Dispose() }
            $null = Close-BenchProfile -Path $profile
        }
    }
}

function Invoke-ScenarioSet {
    param([string]$Name, [scriptblock]$Action)
    if ($Only -notcontains 'all' -and $Only -notcontains $Name) { return }
    & $Action
}

# --- Host setup (DPI awareness must precede any UIA/System.Drawing call). ---
$driverBin = Join-Path $script:BenchRoot 'bin'
$driverDll = New-BenchDriverAssemblyPath -BinRoot $driverBin -RunId $script:RunId -SystemTempRoot ([IO.Path]::GetTempPath())
Add-Type -Path $script:DriverSource -OutputAssembly $driverDll -OutputType Library
Add-Type -Path $driverDll
[void][GMarkBench.DesktopSession]::EnablePerMonitorDpiAwareness()
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type -AssemblyName System.Drawing.Common
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class GdiCapture {
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr hwnd, IntPtr hdc, uint flags);
}
'@

if ($GenerateFixtures -or -not (Test-Path -LiteralPath (Join-Path $FixtureDirectory 'manifest.json') -PathType Leaf)) {
    $python = (Get-Command python -ErrorAction Stop).Source
    $genArgs = @($script:Generator, '--out', $FixtureDirectory)
    & $python @genArgs
    if ($LASTEXITCODE -ne 0) { throw "Fixture generation failed with exit code $LASTEXITCODE" }
}
$fixtureManifest = Read-FixtureManifest
if ($null -eq $fixtureManifest) { throw 'Fixture manifest was not created' }

# Capture environment metadata without recording user document bodies.
$envMeta = [ordered]@{
    captured_at_utc = [DateTime]::UtcNow.ToString('o')
    executable = $Executable
    executable_sha256 = Get-BenchFileSha256 -Path $Executable
    executable_size_bytes = (Get-Item -LiteralPath $Executable).Length
    host_powershell = $PSVersionTable.PSVersion.ToString()
    host_os = [Environment]::OSVersion.VersionString
    host_session_id = (Get-Process -Id $PID).SessionId
    boundary = 'real Release app on private Windows desktop with isolated GMARK_UI_CHECK_ROOT/TEMP; posted Win32 messages; no SendInput/clipboard/foreground'
}
try {
    $envMeta['git_head'] = (& git -C $script:RepoRoot rev-parse HEAD 2>$null | Out-String).Trim()
    $envMeta['git_status_short'] = (& git -C $script:RepoRoot status --short 2>$null | Out-String).Trim()
} catch {
    $envMeta['git_metadata'] = "unavailable: $($_.Exception.Message)"
}
try {
    $cpu = Get-CimInstance Win32_Processor | Select-Object -First 1
    $envMeta['cpu'] = [string]$cpu.Name
    $envMeta['logical_processors'] = [int]$cpu.NumberOfLogicalProcessors
    $os = Get-CimInstance Win32_OperatingSystem
    $envMeta['os_caption'] = [string]$os.Caption
    $envMeta['memory_bytes'] = [long]$os.TotalVisibleMemorySize * 1024
    $gpus = @(Get-CimInstance Win32_VideoController | Select-Object Name, CurrentHorizontalResolution, CurrentVerticalResolution, CurrentRefreshRate)
    $envMeta['video_controllers'] = $gpus
    $envMeta['primary_display'] = @(Get-CimInstance Win32_DesktopMonitor | Select-Object Name, ScreenWidth, ScreenHeight)
} catch {
    $envMeta['hardware_metadata'] = "unavailable: $($_.Exception.Message)"
}
try {
    $rustcVersion = (& rustc --version 2>$null | Out-String).Trim()
    $cargoVersion = (& cargo --version 2>$null | Out-String).Trim()
    $pythonVersion = (& python --version 2>$null | Out-String).Trim()
    $envMeta['rustc'] = $rustcVersion
    $envMeta['cargo'] = $cargoVersion
    $envMeta['python'] = $pythonVersion
} catch {
    $envMeta['toolchain_metadata'] = "unavailable: $($_.Exception.Message)"
}
$versionProfile = $null
try {
    $versionProfile = Get-NewProfile
    $versionInfo = [Diagnostics.ProcessStartInfo]::new()
    $versionInfo.FileName = $Executable
    $versionInfo.Arguments = '--version'
    $versionInfo.UseShellExecute = $false
    $versionInfo.CreateNoWindow = $true
    $versionInfo.RedirectStandardOutput = $true
    $versionInfo.RedirectStandardError = $true
    $versionInfo.EnvironmentVariables['GMARK_UI_CHECK_ROOT'] = $versionProfile
    $versionProcess = [Diagnostics.Process]::Start($versionInfo)
    if ($versionProcess.WaitForExit(5000)) {
        $envMeta['executable_version_stdout'] = $versionProcess.StandardOutput.ReadToEnd().Trim()
        $envMeta['executable_version_exit'] = $versionProcess.ExitCode
    }
    else {
        $versionProcess.Kill($true)
        $envMeta['executable_version_stdout'] = 'timeout'
    }
}
catch {
    $envMeta['executable_version_stdout'] = 'error'
}
if ($null -ne $versionProfile) { $null = Close-BenchProfile -Path $versionProfile }
$envMeta['fixture_manifest'] = $fixtureManifest
$metaPath = Join-Path $OutputDirectory 'environment.json'
$envMeta | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $metaPath -Encoding utf8

# One private-desktop warm-up protects UIA COM initialization from skewing the
# first recorded startup sample; it is recorded separately as warmup evidence.
$warmProfile = Get-NewProfile
$warmSession = $null
try {
    $warm = Open-BenchSession -Profile $warmProfile
    $warmSession = $warm.Session
    $null = $warmSession.WaitForWindow(15000, $true)
    $null = Wait-UiaElementByName -Session $warmSession -Name 'Live rendered view' -TimeoutMs 15000
    Start-Sleep -Milliseconds 200
    $null = Close-BenchSession -Session $warmSession -Dirty $false -TimeoutMs 4000
    Add-BenchSample -Scenario 'warmup' -Group 'host_warmup' -Status 'ok' -Boundary 'host UIA/desktop initialization warmup; not part of startup percentiles' -Metrics @{ warmup_done = $true }
}
catch {
    Add-BenchSample -Scenario 'warmup' -Group 'host_warmup' -Status 'error' -Notes $_.Exception.Message
}
finally {
    if ($null -ne $warmSession) { $warmSession.Dispose() }
    $null = Close-BenchProfile -Path $warmProfile
}

try {
    Invoke-ScenarioSet 'startup' { Invoke-StartupScenario -Warm $false; Invoke-StartupScenario -Warm $true }
    Invoke-ScenarioSet 'open' { Invoke-OpenScenario }
    Invoke-ScenarioSet 'typing' { Invoke-TypingScenario }
    Invoke-ScenarioSet 'typing_plain' { Invoke-TypingPlainScenario }
    Invoke-ScenarioSet 'modes' { Invoke-ModesScenario }
    Invoke-ScenarioSet 'scroll' { Invoke-ScrollScenario }
    Invoke-ScenarioSet 'ime' { Invoke-ImeProbeScenario }
    Invoke-ScenarioSet 'drag' { Invoke-DragScenario }
    Invoke-ScenarioSet 'resize_split' { Invoke-ResizeSplitScenario }
    Invoke-ScenarioSet 'paged' { Invoke-PagedScenario }
    Invoke-ScenarioSet 'tabs' { Invoke-TabsScenario }
    Invoke-ScenarioSet 'multipane' { Invoke-MultipaneScenario }
    Invoke-ScenarioSet 'reclaim' { Invoke-ReclaimScenario }
    Invoke-ScenarioSet 'proof_plain' { Invoke-ProofPlainScenario }
}
finally {
    $script:RawWriter.Dispose()
    # Release any profile left active by an unexpected abort; normal scenarios
    # already released their own profiles and KeepProfiles marks them kept.
    Close-BenchRemainingProfiles -State $script:ProfileState -Keep:$KeepProfiles
}

# Aggregate raw samples through the shared helper: failed/timeout/error/meta
# records are reported independently and never enter successful latency stats.
$summaryMetadata = [ordered]@{
    label = $Label
    executable = $Executable
    executable_sha256 = $envMeta.executable_sha256
    output_directory = $OutputDirectory
    raw_samples = $script:RawPath
    environment = $metaPath
    kept_profiles = @($script:ProfileState.Kept)
}
$summary = New-BenchSummary -Records $script:Samples.ToArray() -Metadata $summaryMetadata
$summaryPath = Join-Path $OutputDirectory 'summary.json'
$invalidSamplesPath = Join-Path $OutputDirectory 'invalid-samples.json'
Write-BenchSummaryFiles -Summary $summary -SummaryPath $summaryPath -InvalidSamplesPath $invalidSamplesPath
Write-Output "summary=$summaryPath"
Write-Output "invalid=$invalidSamplesPath"
Write-Output "raw=$($script:RawPath)"
Write-Output ("samples=" + $script:Samples.Count)
