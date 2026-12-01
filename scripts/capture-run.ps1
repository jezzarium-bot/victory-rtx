param(
    [string]$Label = "smoke",
    [ValidateSet("release", "diag")]
    [string]$Profile = "diag",
    [ValidateSet("series-s", "series-x")]
    [string]$Console = "series-s",
    [int]$DurationSec = 45,
    [string]$GameDir = "d:\GTA.6.Recomp-InsaneRamZes\Game",
    [string]$OutRoot = "C:\victory-rtx-runs",
    [switch]$HybridUma,
    [switch]$Thin,
    [switch]$AutoStory,
    [string]$AutoInput = "",
    [int]$CaptureEvery = 15,
    [string]$BaselineDir = "",
    [string]$LogLevel = "info"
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

    $GameExe = Join-Path $GameDir "game_scarlett_master.exe"
    if (-not (Test-Path $Exe)) {
        throw "Built binary not found at $Exe"
    }
    if (-not (Test-Path $GameExe)) {
        throw "Title executable not found at $GameExe"
    }

    $env:VICTORY_GAME_DIR = $GameDir
    $env:VICTORY_CACHE_DIR = Join-Path $env:LOCALAPPDATA "VIctory\cache"
    $StreamlineDir = Join-Path $env:LOCALAPPDATA "VIctory\nvidia-sdk\Streamline\bin\x64"
    if (Test-Path $StreamlineDir) {
        $env:VICTORY_STREAMLINE_DIR = $StreamlineDir
    }
    $env:VICTORY_LOG = $LogLevel

    # Standard runtime tuning from Play-VIctory.cmd
    $env:VICTORY_AMBIENT_AIR = "1.5"
    $env:VICTORY_TEXTURE_NO_WAIT = "1"
    $env:VICTORY_RELAY = "2"
    $env:VICTORY_WIDE_BACK = "1"
    $env:VICTORY_CARD_REHASH_RUNS = "1"
    $env:VICTORY_JOIN_COPIES = "1"
    $env:VICTORY_INDIRECT_WINDOW = "1"
    $env:VICTORY_RELAY_COPY = "1"
    $env:VICTORY_CARD_STEPS = "2"
    $env:VICTORY_INDIRECT_BATCH = "2"
    $env:VICTORY_MAP_THREADS = "1"
    $env:VICTORY_CARD_AWAKE = "1"
    $env:VICTORY_SHOW_AFTER = "1"
    $env:VICTORY_AMBIENT = "0.8"
    $env:VICTORY_JOIN_PARTS = "8"
    $env:VICTORY_UPLOAD_AHEAD = "1"
    $env:VICTORY_LEVELS_ON_DEMAND = "1"
    $env:VICTORY_CARD_BUFFERS_MIN_KB = "64"

    $env:VICTORY_TELEMETRY = Join-Path $RunDir "telemetry.jsonl"
    $env:VICTORY_CAPTURE = $RunDir
    $env:VICTORY_CAPTURE_WORLD = "1"
    $env:VICTORY_CAPTURE_EVERY = "$CaptureEvery"
    if ($HybridUma) { $env:VICTORY_HYBRID_UMA = "1" } else { Remove-Item Env:VICTORY_HYBRID_UMA -ErrorAction SilentlyContinue }
    if ($Thin) { $env:VICTORY_THIN = "1" } else { Remove-Item Env:VICTORY_THIN -ErrorAction SilentlyContinue }
    if ($AutoInput) {
        $env:VICTORY_AUTO_INPUT = $AutoInput
    } elseif ($AutoStory) {
        $env:VICTORY_AUTO_INPUT = "10000:A:300,15000:A:300,20000:A:300,26000:A:300,32000:A:300,38000:A:300"
    } else {
        Remove-Item Env:VICTORY_AUTO_INPUT -ErrorAction SilentlyContinue
    }

    $StdoutLog = Join-Path $RunDir "stdout.log"
    $StderrLog = Join-Path $RunDir "stderr.log"
    $Args = @("run", "`"$GameExe`"", "--console", $Console, "--execute")

    Write-Host "Starting timed run ($DurationSec s) -> $RunDir"
    $Proc = Start-Process -FilePath $Exe -ArgumentList $Args -WorkingDirectory $GameDir `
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
    Remove-Item Env:VICTORY_AUTO_INPUT -ErrorAction SilentlyContinue
    Pop-Location
}
