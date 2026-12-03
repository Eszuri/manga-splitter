$ErrorActionPreference = "Stop"
Set-Location $PSScriptRoot

$running = Get-Process -Name "manga-splitter" -ErrorAction SilentlyContinue
if ($running) {
    Write-Host "[i] Menghentikan manga-splitter.exe lama yang masih berjalan..." -ForegroundColor Yellow
    $running | Stop-Process -Force
    Start-Sleep -Milliseconds 400
}

Write-Host "[+] Mengompilasi manga-splitter (Windows Release)..." -ForegroundColor Cyan
cargo build -p splitter-server --release
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$exePath = "target/release/manga-splitter.exe"
if (Test-Path $exePath) {
    $exeSize = [math]::Round((Get-Item $exePath).Length / 1MB, 2)
    Write-Host "[✓] Selesai! Binary siap: $exePath ($exeSize MB)" -ForegroundColor Green
}
