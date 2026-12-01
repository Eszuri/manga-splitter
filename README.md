# 🦀 Manga Splitter — Rust (Windows & Android Termux)

Aplikasi pemotong gambar manga/webtoon panjang yang berjalan **100% secara lokal** (tanpa upload ke cloud/hosting) di **Windows** maupun **Android (via Termux)**.

---

## 💻 1. Cara Menjalankan di Windows

Jalankan langsung file rilis:
```powershell
.\rust\target\release\manga-splitter.exe
```
Jendela **Server Runner** akan terbuka → klik **🌐 Buka di Browser**.
- Klik **▶️ Proses** untuk melihat hasil potongan langsung di panel **Hasil** tanpa menyimpan ke disk.
- Klik **💾 Simpan ke Folder** untuk membuka **Windows File Explorer** dan memilih bebas folder tujuan.
- Klik **📦 Download ZIP** untuk mengunduh seluruh potongan dalam satu file `.zip`.

Untuk mengompilasi ulang di Windows:
```powershell
powershell -ExecutionPolicy Bypass -File .\rust\build.ps1
```

---

## 📱 2. Cara Menjalankan di Android (Termux)

1. Buka aplikasi **Termux** di Android.
2. Instal Rust & beri izin akses penyimpanan HP (cukup sekali saja):
   ```bash
   pkg update && pkg install -y rust git
   termux-setup-storage
   ```
3. Masuk ke folder `rust/` proyek ini, lalu jalankan skrip otomatis:
   ```bash
   cd manga-splitter/rust
   sh run-termux.sh
   ```
   *(Atau manual: `cargo run --release`)*

Server akan menyala di `http://127.0.0.1:3000` (buka alamat tersebut secara manual di browser HP Anda):
- Garis potong dapat langsung **digeser dengan jari** di layar sentuh, atau ketuk **`+ Garis`** untuk menambah titik potong manual.
- Tombol **💾 Simpan ke Folder** membuka penjelajah folder HP (`📱 Internal HP`, `📥 Download`, `🖼️ Pictures`, bisa buat folder baru) dan otomatis memindai file ke Galeri Android (`termux-media-scan`).
