#!/data/data/com.termux/files/usr/bin/sh
set -e

cd "$(dirname "$0")"

if ! command -v cargo >/dev/null 2>&1; then
  echo "[+] Menginstal Rust di Termux..."
  pkg update -y && pkg install -y rust
fi

if [ ! -d "$HOME/storage" ]; then
  echo "[i] Meminta izin akses penyimpanan HP (klik Allow/Izinkan jika muncul popup)..."
  termux-setup-storage || true
fi

if [ ! -f "target/release/manga-splitter" ]; then
  echo "[+] Kompilasi pertama kali (hanya 1x, mohon tunggu)..."
  cargo build -p splitter-server --release
fi

echo "[+] Menjalankan Manga Splitter..."
exec ./target/release/manga-splitter "$@"
