[CmdletBinding()]
param(
    [ValidateSet('Quick', 'Live', 'Window', 'All')]
    [string]$Mode = 'Quick',
    [string]$Adapter = $env:RUST_BLUEPRINT_TEST_DAP_ADAPTER,
    [ValidateRange(1, 100)]
    [int]$Repeat = 1,
    [switch]$Stress,
    [switch]$Lean
)
$ErrorActionPreference = 'Stop'
$hostOptions = if ($Lean) { @('--config','profile.dev.debug=0','--config','profile.test.debug=0') } else { @() }
function Invoke-DebugTests {
    param([string]$Package, [string]$Filter, [switch]$Ignored, [switch]$RequireLive)
    $arguments = @('test','--locked','-p',$Package,'--lib','--',$Filter,'--test-threads=1','--nocapture')
    if ($Ignored) { $arguments += '--ignored' }
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $lines = cargo @hostOptions @arguments 2>&1 | ForEach-Object { Write-Host $_; "$_" }
    $report = $lines -join [Environment]::NewLine
    if ($LASTEXITCODE -ne 0 -or $report -notmatch 'test result: ok\. ([1-9][0-9]*) passed') {
        throw "Failed or empty test suite $Package / $Filter"
    }
    $count = $Matches[1]
    if ($RequireLive) {
        foreach ($kind in 'bin','example','test','lib') {
            if ($report -notmatch "debug-metric $kind start-to-pause-ms=") {
                throw "No live CodeLLDB stop observed for $kind"
            }
        }
    }
    Write-Host "$Package / $Filter passed $count tests in $($timer.Elapsed.TotalSeconds.ToString('F1')) s"
}
$previous = @{}
foreach ($name in 'APPDATA','RUST_BLUEPRINT_DEBUG_TIMINGS','RUST_BLUEPRINT_TEST_DAP_ADAPTER','RUST_BLUEPRINT_TRACE_WRAPPER_EXECUTABLE') {
    $previous[$name] = [Environment]::GetEnvironmentVariable($name)
}
Push-Location (Join-Path $PSScriptRoot '..')
try {
    if ($Mode -ne 'Quick') {
        if (-not $Adapter -or -not (Test-Path -LiteralPath $Adapter -PathType Leaf)) {
            throw 'Set RUST_BLUEPRINT_TEST_DAP_ADAPTER or pass -Adapter pointing to CodeLLDB.'
        }
        $env:RUST_BLUEPRINT_TEST_DAP_ADAPTER = (Resolve-Path -LiteralPath $Adapter).Path
        cargo @hostOptions build --locked -p blueprint-app --bin rust-blueprint --features gpui-ui
        if ($LASTEXITCODE -ne 0) { throw 'Failed to build the trace wrapper' }
        $encoding = [Console]::OutputEncoding
        try {
            [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
            $metadata = cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
        } finally {
            [Console]::OutputEncoding = $encoding
        }
        if ($LASTEXITCODE -ne 0) { throw 'Cargo metadata failed' }
        $exe = if ($env:OS -eq 'Windows_NT') { 'rust-blueprint.exe' } else { 'rust-blueprint' }
        $env:RUST_BLUEPRINT_TRACE_WRAPPER_EXECUTABLE = (Resolve-Path -LiteralPath (Join-Path $metadata.target_directory "debug/$exe")).Path
    }
    if ($Mode -in 'Quick','All') {
        & ./scripts/check-architecture.ps1
        Invoke-DebugTests blueprint-application 'execution::'
        Invoke-DebugTests blueprint-application 'project::tracing::'
        Invoke-DebugTests blueprint-compiler 'debug_input_expressions'
        Invoke-DebugTests blueprint-infrastructure 'project::dap'
        Invoke-DebugTests blueprint-infrastructure 'project::runner::trace_tests::debug_'
        Invoke-DebugTests blueprint-infrastructure 'cargo_test_job_reports_command_and_classifies_real_results'
        Invoke-DebugTests blueprint-editor 'gpui_editor::trace_view::tests::'
    }
    if ($Mode -in 'Live','All') {
        $env:RUST_BLUEPRINT_DEBUG_TIMINGS = '1'
        if ($Stress) { Invoke-DebugTests blueprint-infrastructure 'dap_restart_stress' -Ignored }
        for ($i = 1; $i -le $Repeat; $i++) {
            Write-Host "Live CodeLLDB iteration $i / $Repeat"
            Invoke-DebugTests blueprint-infrastructure 'project::runner::trace_tests::dap_' -RequireLive
        }
    }
    if ($Mode -in 'Window','All') {
        if ($env:OS -ne 'Windows_NT') { throw 'Native debugger checks require Windows' }
        $profilePath = Join-Path ([IO.Path]::GetTempPath()) ("bp-debug-" + [guid]::NewGuid().ToString('N'))
        $env:APPDATA = (New-Item -ItemType Directory -Path $profilePath).FullName
        Invoke-DebugTests blueprint-editor 'live_match_breakpoint' -Ignored
        Invoke-DebugTests blueprint-editor 'trace_panel_uses_actual_dock_width_and_preserves_selection' -Ignored
    }
} finally {
    foreach ($name in $previous.Keys) {
        [Environment]::SetEnvironmentVariable($name, $previous[$name])
    }
    Pop-Location
}
