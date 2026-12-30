[CmdletBinding()]
param([switch]$Fast)
$ErrorActionPreference = 'Stop'
Push-Location $PSScriptRoot
try {
    $profile = if ($Fast) { 'fast' } else { 'release' }
    $target = Join-Path $PSScriptRoot 'target'
    cargo build --locked -p smooth-shell --profile $profile --target-dir $target
    if ($LASTEXITCODE -ne 0) { throw "Cargo failed: $LASTEXITCODE" }
    $dist = Join-Path $PSScriptRoot 'dist'
    $data = Join-Path $dist 'Smooth\Data'
    New-Item -ItemType Directory -Force -Path $data | Out-Null
    Copy-Item -LiteralPath (Join-Path $target "$profile\smooth.exe") -Destination (Join-Path $dist 'CloudGrid.exe')
    $layout = Join-Path $dist 'layout.json'
    $config = Join-Path $data 'config.toml'
    if (!(Test-Path -LiteralPath $layout)) { Copy-Item -LiteralPath 'defaults\layout.json' -Destination $layout }
    if (!(Test-Path -LiteralPath $config)) { Copy-Item -LiteralPath 'defaults\config.toml' -Destination $config }
    Write-Output (Join-Path $dist 'CloudGrid.exe')
} finally {
    Pop-Location
}
