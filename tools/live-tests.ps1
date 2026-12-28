# Runs the live tests one at a time and says so on the screen, so nobody has
# to guess whether the laptop is free. Run it on an idle desktop.
# Usage: powershell -ExecutionPolicy Bypass -File tools\live-tests.ps1 [-Only text]
param([string]$Only = '')
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot)

cmd /c 'cargo build --workspace 2>&1' | Select-Object -Last 1
if ($LASTEXITCODE) { exit 1 }

# cargo prints one JSON line per artifact. Only test programs have both.
$programs = cmd /c 'cargo test --lib --test live_mcp --no-run --message-format=json 2>nul' |
    ForEach-Object { $_ | ConvertFrom-Json } |
    Where-Object { $_.executable -and $_.profile.test } |
    ForEach-Object { $_.executable }
$tests = foreach ($program in $programs) {
    & $program --list --ignored | Where-Object { $_ -match '^(\S*live_\S+): test$' -and $_ -match $Only } |
        ForEach-Object { [pscustomobject]@{ Program = $program; Name = $_ -replace ': test$' } }
}
$tests = @($tests)
if (!$tests) { 'No live tests found.'; exit 1 }

$start = New-Object Diagnostics.ProcessStartInfo
$start.FileName = Join-Path $PWD 'target\debug\deskleash-panel.exe'
$start.Arguments = 'notice'
$start.UseShellExecute = $false
$start.RedirectStandardInput = $true
$notice = [Diagnostics.Process]::Start($start)
function Say($text) {
    if (!$notice.HasExited) {
        $notice.StandardInput.WriteLine($text)
        $notice.StandardInput.Flush()
    }
}

$failed = @()
try {
    Say 'Tests start in 5 seconds. Hands off, please'
    Start-Sleep 5
    $n = 0
    foreach ($test in $tests) {
        $n++
        Say "Running tests, $n of $($tests.Count). Don't touch anything, even the card"
        $output = cmd /c "`"$($test.Program)`" --exact $($test.Name) --ignored --nocapture 2>&1"
        if ($LASTEXITCODE) {
            $failed += $test.Name
            "FAILED $($test.Name)"
            $output | Select-Object -Last 15
        }
    }
    if ($failed) { Say 'Tests finished, some failed. You can use your laptop' }
    else { Say 'Tests finished, all passed. You can use your laptop' }
    Start-Sleep 5
} finally {
    if (!$notice.HasExited) { $notice.StandardInput.Close() }
}
"$($tests.Count - $failed.Count) of $($tests.Count) live tests passed"
if ($failed) { exit 1 }
