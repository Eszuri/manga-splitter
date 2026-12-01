$ErrorActionPreference = "Stop"
Set-Location $PSScriptRoot

Write-Host "[+] Mengompilasi manga-splitter (Windows Release)..." -ForegroundColor Cyan
cargo build -p splitter-server --release
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$exePath = "target/release/manga-splitter.exe"
if (Test-Path $exePath) {
    $exeSize = [math]::Round((Get-Item $exePath).Length / 1MB, 2)
    Write-Host "[✓] Selesai! Binary siap: rust/$exePath ($exeSize MB)" -ForegroundColor Green
}
