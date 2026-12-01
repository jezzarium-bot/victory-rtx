param(
    [string]$Label = "smoke",
    [ValidateSet("release", "diag")]
    [string]$Profile = "diag",
    [ValidateSet("series-s", "series-x")]
    [string]$Console = "series-s",
    [ValidateSet("off", "dlaa", "quality", "balanced", "performance")]
    [string]$Dlss = "off",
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

    # Standard runtime tuning from scripts/play-foxhound.ps1 (safe fast path)
    $env:VICTORY_JOIN_PARTS = "8"
    $env:VICTORY_RELAY = "2"
    $env:VICTORY_RELAY_COPY = "1"
    $env:VICTORY_WIDE_BACK = "1"
    $env:VICTORY_CARD_REHASH_RUNS = "1"
    $env:VICTORY_JOIN_COPIES = "1"
    $env:VICTORY_CARD_STEPS = "2"
    $env:VICTORY_CARD_AWAKE = "1"
    $env:VICTORY_CARD_BUFFERS_MIN_KB = "64"
    $env:VICTORY_INDIRECT_WINDOW = "1"
    $env:VICTORY_INDIRECT_BATCH = "2"
    $env:VICTORY_UPLOAD_AHEAD = "1"
    $env:VICTORY_SHOW_AFTER = "1"
    $env:VICTORY_MAP_THREADS = "1"
    $env:VICTORY_WC_NO_BACK = "1"
    $env:VICTORY_WC_NO_BACK_MIN_KB = "1024"
    $env:VICTORY_SOFT_VIEWS = "copies"
    $env:VICTORY_TEXTURE_POOL = "1"
    $env:VICTORY_RIPE_BLOCKS = "0"
    $env:VICTORY_TEXTURE_NO_WAIT = "1"
    $env:VICTORY_TEXTURE_CATCHUP = "0"
    $env:VICTORY_TEXTURE_STAGE_MS = "16"
    $env:VICTORY_LEVELS_ON_DEMAND = "0"
    $env:VICTORY_PRELUDE_UPLOADS = "1"
    $env:VICTORY_SHOW_NEW_LATER = "1"
    $env:VICTORY_POOL_SMALL = "0"
    $env:VICTORY_TABLED_REREAD = "1"
    $env:VICTORY_QUEUE_HOST_TEXTURES = "0"
    $env:VICTORY_TEXSPK_PASS_MS = "8"
    $env:VICTORY_PASSES_HOT = "1"
    $env:VICTORY_SUBMIT_SPLIT = "1"
    $env:VICTORY_ASK_FIRST = "1"
    $env:VICTORY_OFF_LINE = "1"
    $env:VICTORY_FAULT_UNLOCKED = "1"
    $env:VICTORY_STORE_BESIDE = "1"
    $env:VICTORY_GUARD_HOT = "50"
    $env:VICTORY_HEAP_SYNC_FIRST = "1"
    $env:VICTORY_SYNC_IN_PLACE = "1"
    $env:VICTORY_SPANS_QUICK = "1"
    $env:VICTORY_SYNC_FINE = "1"
    $env:VICTORY_HEAP_SYNC_AT_SUBMIT = "1"
    $env:VICTORY_HELPER_PRIORITY = "1"
    $env:VICTORY_AMBIENT = "0.8"
    $env:VICTORY_AMBIENT_AIR = "1.5"
    $env:VICTORY_AMBIENT_SPECULAR = "1"
    $env:VICTORY_EARLY_DEPTH = "1"
    $env:VICTORY_LEAVE_OUT = "02384a60fda6f2d0,731a39171b568298"
    $env:VICTORY_PIPELINE_BOOK = "1"

    if ($Console -eq "series-x") {
        $env:VICTORY_NATIVE_1440P = "1"
    } else {
        Remove-Item Env:VICTORY_NATIVE_1440P -ErrorAction SilentlyContinue
    }
    if ($Dlss -ne "off" -and (Test-Path (Join-Path $StreamlineDir "sl.interposer.dll"))) {
        $env:VICTORY_DLSS = "1"
        $env:VICTORY_DLSS_MODE = $Dlss
    } else {
        Remove-Item Env:VICTORY_DLSS -ErrorAction SilentlyContinue
        Remove-Item Env:VICTORY_DLSS_MODE -ErrorAction SilentlyContinue
    }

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
    Remove-Item Env:VICTORY_NATIVE_1440P -ErrorAction SilentlyContinue
    Remove-Item Env:VICTORY_DLSS -ErrorAction SilentlyContinue
    Remove-Item Env:VICTORY_DLSS_MODE -ErrorAction SilentlyContinue
    Pop-Location
}
