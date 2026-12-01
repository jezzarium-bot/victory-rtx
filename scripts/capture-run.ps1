param(
    [string]$Label = "smoke",
    [ValidateSet("release", "diag")]
    [string]$Profile = "diag",
    [int]$DurationSec = 45,
    [string]$GameDir = "d:\GTA.6.Recomp-InsaneRamZes\Game",
    [string]$OutRoot = "C:\victory-rtx-runs",
    [switch]$HybridUma,
    [switch]$Thin,
    [int]$CaptureEvery = 30,
    [string]$BaselineDir = ""
)

$ErrorActionPreference = "Stop"
$env:CARGO_TARGET_DIR = "C:\victory-rtx-target"
$RepoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $RepoRoot

try {
    $Stamp = Get-Date -Format "yyyyMMdd-HHmmss"
    $RunDir = Join-Path $OutRoot "$Stamp-$Label"
    New-Item -ItemType Directory -Force -Path $RunDir | Out-Null

    if ($Profile -eq "diag") {
        cargo build --profile diag -p victory --features diagnostics
        $Exe = "C:\victory-rtx-target\diag\victory.exe"
    } else {
        cargo build --release -p victory
        $Exe = "C:\victory-rtx-target\release\victory.exe"
    }

    if (-not (Test-Path $Exe)) {
        throw "Built binary not found at $Exe"
    }
    if (-not (Test-Path $GameDir)) {
        throw "Game directory not found at $GameDir"
    }

    $env:VICTORY_TELEMETRY = Join-Path $RunDir "telemetry.jsonl"
    $env:VICTORY_CAPTURE = $RunDir
    $env:VICTORY_CAPTURE_WORLD = "1"
    $env:VICTORY_CAPTURE_EVERY = "$CaptureEvery"
    if ($HybridUma) { $env:VICTORY_HYBRID_UMA = "1" } else { Remove-Item Env:VICTORY_HYBRID_UMA -ErrorAction SilentlyContinue }
    if ($Thin) { $env:VICTORY_THIN = "1" } else { Remove-Item Env:VICTORY_THIN -ErrorAction SilentlyContinue }

    $StdoutLog = Join-Path $RunDir "stdout.log"
    $StderrLog = Join-Path $RunDir "stderr.log"

    Write-Host "Starting timed run ($DurationSec s) -> $RunDir"
    $Proc = Start-Process -FilePath $Exe -WorkingDirectory $GameDir `
        -RedirectStandardOutput $StdoutLog -RedirectStandardError $StderrLog -PassThru

    $Finished = $Proc.WaitForExit($DurationSec * 1000)
    if (-not $Finished) {
        Write-Host "Duration elapsed ($DurationSec s); stopping process cleanly..."
        Stop-Process -Id $Proc.Id -Force -ErrorAction SilentlyContinue
        $Proc.WaitForExit(5000) | Out-Null
    } else {
        Write-Host "Process exited early with code $($Proc.ExitCode)"
    }

    $HasTelemetry = Test-Path $env:VICTORY_TELEMETRY
    $Pngs = Get-ChildItem $RunDir -Filter "*.png" -ErrorAction SilentlyContinue
    if ($HasTelemetry -or ($Pngs.Count -gt 0)) {
        if ($BaselineDir -and (Test-Path $BaselineDir)) {
            cargo xtask report $RunDir --baseline $BaselineDir --markdown | Tee-Object -FilePath (Join-Path $RunDir "report.md")
        } else {
            cargo xtask report $RunDir --markdown | Tee-Object -FilePath (Join-Path $RunDir "report.md")
        }
    } else {
        Write-Warning "No telemetry or PNG captures produced in $RunDir; inspect stderr.log/stdout.log."
    }
}
finally {
    Remove-Item Env:VICTORY_TELEMETRY -ErrorAction SilentlyContinue
    Remove-Item Env:VICTORY_CAPTURE -ErrorAction SilentlyContinue
    Remove-Item Env:VICTORY_CAPTURE_WORLD -ErrorAction SilentlyContinue
    Remove-Item Env:VICTORY_CAPTURE_EVERY -ErrorAction SilentlyContinue
    Pop-Location
}
