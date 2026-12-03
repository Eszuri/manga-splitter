# 🦀 Manga Splitter — Rust (Windows, Android Termux, & Auto Browser Extension)

Aplikasi pemotong gambar manga/webtoon panjang yang berjalan **100% secara lokal** di **Windows** maupun **Android (via Termux)**, lengkap dengan **Browser Extension otomatis** yang bekerja di belakang layar pada semua URL.

---

## 💻 1. Menjalankan Server di Windows

Kompilasi rilis:
```powershell
powershell -ExecutionPolicy Bypass -File .\build.ps1
```
Jalankan:
```powershell
.\target\release\manga-splitter.exe
```

---

## 📱 2. Menjalankan Server di Android (Termux)

```bash
pkg update && pkg install -y rust git
termux-setup-storage
cd manga-splitter
sh run-termux.sh
```
Server aktif di `http://127.0.0.1:3000`.

---

## 🧩 3. Browser Extension Otomatis (`extension/`)

1. Buka `edge://extensions` atau `chrome://extensions` → aktifkan **Developer mode** → klik **Load unpacked** → pilih folder `extension/`.
2. Di dalam popup hanya ada indikator **`Server Aktif`** dan **1 tombol switch `Aktif / Nonaktif`**.
3. Saat **Aktif**, ekstensi otomatis mendeteksi gambar panjang (`> 2000px`) di halaman web mana pun, memotongnya di celah panel/valley lewat server lokal, dan langsung mengganti gambar di halaman web tersebut. Jika server belum nyala atau gambar tidak memiliki celah potong, gambar dibiarkan apa adanya tanpa pesan error apa pun.
