$ErrorActionPreference = 'Stop'

$Game = 'C:\Uygulamalar\Grand Theft Auto VI\game\game_scarlett_master.exe'

$runDir = $PSScriptRoot
$repoRoot = Split-Path -Parent $runDir
$releaseDir = Join-Path $repoRoot 'target\release'
$exe = Join-Path $releaseDir 'vodka.exe'
$getRuntimes = Join-Path $repoRoot 'scripts\get-runtimes.ps1'

if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) {
    throw "vodka.exe bulunamadi: $exe (once 'cargo build --release -p larp' calistirin)."
}
if (-not (Test-Path -LiteralPath $Game -PathType Leaf)) {
    throw "Oyun calistirilabilir dosyasi bulunamadi: $Game"
}

$appDataRoot = Join-Path $env:APPDATA 'vodka-rdna-dev'
$dataDir = Join-Path $appDataRoot 'data'
$cacheDir = Join-Path $appDataRoot 'cache'
$logsDir = Join-Path $runDir 'logs'
$shaderDir = Join-Path $runDir 'shader-replace'
$fsrDir = Join-Path $runDir 'fsr'

New-Item -ItemType Directory -Force -Path $dataDir, $cacheDir, $logsDir | Out-Null

# Ensure D3D12 Agility SDK 1.620.2 sits beside target\release\vodka.exe (agility.rs: .\D3D12\)
if (-not (Test-Path -LiteralPath (Join-Path $releaseDir 'D3D12\D3D12Core.dll') -PathType Leaf)) {
    Write-Host 'Downloading D3D12 Agility SDK into target\release\D3D12\ ...'
    & $getRuntimes -Destination $releaseDir -Components D3D12
}

# Ensure replacement shaders and AMD FidelityFX FSR runtime exist under run\
$needRun = @()
if (-not (Test-Path -LiteralPath $shaderDir -PathType Container) -or -not (Get-ChildItem -LiteralPath $shaderDir -Filter '*.dxil' -File -ErrorAction SilentlyContinue | Select-Object -First 1)) {
    $needRun += 'Shaders'
}
if (-not (Test-Path -LiteralPath (Join-Path $fsrDir 'amd_fidelityfx_loader_dx12.dll') -PathType Leaf)) {
    $needRun += 'FSR'
}
if ($needRun.Count -gt 0) {
    Write-Host "Downloading $($needRun -join ', ') into $runDir ..."
    & $getRuntimes -Destination $runDir -Components $needRun
}

# Process-local environment for RX 6600 (8 GB / ~6.8 GB WDDM) + 16 GB RAM + i5-14400F
$env:LARP_DATA_DIR = $dataDir
$env:LARP_CACHE_DIR = $cacheDir
$env:LARP_SHADER_REPLACE = $shaderDir
$env:LARP_FSR_PATH = $fsrDir
$env:LARP_XESS_PATH = Join-Path $releaseDir 'xess'
$env:LARP_CRASH_LOG = Join-Path $logsDir 'crashes.log'
$env:LARP_PERF_LOG = Join-Path $logsDir 'perf.csv'

# VRAM & 16 GB RAM caps
$env:LARP_KEPT_MIPS_MB = '256'
Remove-Item Env:LARP_KEEP_GRAPHICS_PIPELINES -ErrorAction SilentlyContinue

# Display & RX 6600 / i5-14400F optimized graphics settings
$env:LARP_RESOLUTION = '1920x1080'
$env:LARP_DISPLAY_MODE = 'borderless'
$env:LARP_HDR = 'off'
$env:LARP_FRAME_RATE = '60'
$env:LARP_UPSCALER = 'fsr'
$env:LARP_UPSCALER_SCALE = 'balanced'
$env:LARP_SHARPENING = '0.3'
$env:LARP_MIP_BIAS = '-0.3'
$env:LARP_FRAME_GENERATOR = 'xess'
$env:LARP_FRAME_GENERATION = 'off'
$env:LARP_ANTI_LAG = 'on'
$env:LARP_TEXTURE_DETAIL = '1 level down'
$env:LARP_DRAW_SCALE = '50%'
$env:LARP_CROWD_DENSITY = '50%'
$env:LARP_TRAFFIC_DENSITY = '50%'

# RDNA 2 glass prepass, RT VRAM cap & skip intro movies
$env:LARP_AMD_GLASS_PREPASS = '1'
$env:LARP_RT_POSITIONS_MB = '256'
$env:LARP_RT_FAST_TRACE = 'off'
$env:LARP_RT_CULL_MIN_BYTES = '32768'
$env:LARP_SKIP_INTRO = '1'
$env:LARP_SUBMIT_AHEAD = '1'

$logFile = Join-Path $logsDir 'play.log'
Write-Host "Binary : $exe"
Write-Host "Game   : $Game"
Write-Host "Data   : $dataDir"
Write-Host "Cache  : $cacheDir"
Write-Host "Log    : $logFile"

$ErrorActionPreference = 'Continue'
& $exe run $Game --execute --console series-s --stream-budget 700 2>&1 | Tee-Object -FilePath $logFile
exit $LASTEXITCODE
