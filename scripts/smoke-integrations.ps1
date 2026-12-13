# Live smoke test for the Vaulta/TRICS adapters. It uses temporary homes and
# never touches the developer's real command or analysis databases.
$ErrorActionPreference = "Stop"
$repo = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$archi = (Resolve-Path (Join-Path $repo "..")).Path
$tv = Join-Path $repo "target/release/tv.exe"
$vaulta = Join-Path $archi "vaulta/target/release/vaulta.exe"
$trics = Join-Path $archi "trics/target/release/trics.exe"
if (-not (Test-Path $tv)) { throw "Build first: cargo build --release -p tv-cli" }
if (-not (Test-Path $vaulta)) { throw "Vaulta release binary missing: $vaulta" }
if (-not (Test-Path $trics)) { throw "TRICS release binary missing: $trics" }

$temp = Join-Path ([System.IO.Path]::GetTempPath()) ("tv-integrations-" + [guid]::NewGuid().ToString("N"))
$agentHome = Join-Path $temp "home"
$project = Join-Path $temp "project"
$vaultaHome = Join-Path $temp "vaulta"
$tricsHome = Join-Path $temp "trics"
New-Item -ItemType Directory -Force -Path $agentHome, (Join-Path $project "src"), $vaultaHome, $tricsHome | Out-Null
$env:TV_HOME = $agentHome
$env:VAULTA_HOME = $vaultaHome
$env:TRICS_HOME = $tricsHome
$config = Join-Path $agentHome "config.toml"
$env:TV_CONFIG = $config
& $tv --config $config init | Out-Null
& $tv --config $config config set integrations.vaulta.command $vaulta | Out-Null
if ($LASTEXITCODE -ne 0) { throw "vaulta config failed" }
& $tv --config $config config set integrations.trics.command $trics | Out-Null
if ($LASTEXITCODE -ne 0) { throw "trics config failed" }
& $tv --config $config config set integrations.replay.enabled false | Out-Null
if ($LASTEXITCODE -ne 0) { throw "replay config failed" }
Set-Content -Path (Join-Path $project "src/main.rs") -Value 'fn main() { println!("hello"); }'
Set-Content -Path (Join-Path $project "README.md") -Value "# integration probe"
& $vaulta add "docker compose up -d" --name "Rebuild services" --json | Out-Null
if ($LASTEXITCODE -ne 0) { throw "vaulta add failed" }
Push-Location $project
try {
    & $trics init --json | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "trics init failed" }
    & $trics atlas index . --json | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "trics index failed" }
    $probe = & $tv --config $config integrations --probe --query docker
    if ($LASTEXITCODE -ne 0) { throw "integration probe failed" }
    if (-not ($probe -match "vaulta.search") -or -not ($probe -match "trics.impact")) {
        throw "search/impact probe did not report both adapters"
    }
    $dockerVersion = & docker info --format '{{.ServerVersion}}' 2>$null
    if ($LASTEXITCODE -eq 0 -and $dockerVersion) {
        & $trics --format json lens stats *> $null
        if ($LASTEXITCODE -ne 0) { throw "TRICS Docker Lens probe failed" }
        Write-Host "PASS: live Vaulta, TRICS and Docker Lens adapters responded" -ForegroundColor Green
    } else {
        Write-Host "PASS: live Vaulta and TRICS adapters responded (Docker daemon unavailable; Lens skipped)" -ForegroundColor Green
    }
} finally {
    Pop-Location
    Remove-Item -Recurse -Force $temp -ErrorAction SilentlyContinue
}
