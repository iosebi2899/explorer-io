# Build an optimized explorer-io and install it for the current user.
# No administrator rights are needed. Uninstall from Settings (Ctrl+,) or
# Windows "Apps & features".
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    cargo build --release -p explorer-io
    if ($LASTEXITCODE -ne 0) { throw "Build failed" }
    $exe = Join-Path $root "target\release\explorer-io.exe"
    Start-Process -FilePath $exe -ArgumentList "--install" -Wait
} finally {
    Pop-Location
}
