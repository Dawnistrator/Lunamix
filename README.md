<div align="center">

<img src="src-tauri/icons/128x128.png" width="76" height="76" alt="Lunamix icon" />

# LUNAMIX

**Streaming Audio Router & Dual-Submix Mixer untuk Windows 10 (21H2+) dan Windows 11.**  
Memisahkan audio yang Anda dengar di headset (`MONITOR`) dari audio yang dikirim ke OBS atau Discord (`STREAM`) menggunakan WASAPI Process Loopback, diproses pada mesin 48 kHz, 32-bit float, 10 ms.

<p>
  <img src="https://img.shields.io/badge/Platform-Windows%2010%2F11%20x64-000000?style=flat-square&labelColor=000000&color=1a1a1a" alt="Windows 10/11 x64" />
  <img src="https://img.shields.io/badge/Engine-48%20kHz%20%7C%2032--bit%20Float%20%7C%2010%20ms-000000?style=flat-square&labelColor=000000&color=1a1a1a" alt="48 kHz 32-bit Float 10 ms" />
  <img src="https://img.shields.io/badge/Stack-Tauri%20v2%20%7C%20Rust%20%7C%20React%2019-000000?style=flat-square&labelColor=000000&color=1a1a1a" alt="Tauri v2 Rust React 19" />
  <a href="https://github.com/Hytam-Tech/Lunamix/releases/latest">
    <img src="https://img.shields.io/badge/Release-v0.1.1-FFFFFF?style=flat-square&labelColor=000000&color=FFFFFF" alt="Release v0.1.1" />
  </a>
</p>

[Fitur](#fitur-utama) · [Arsitektur](#arsitektur-audio) · [Instalasi](#instalasi) · [Panduan Setup](#panduan-setup) · [Kontrol UI](#referensi-kontrol) · [Development](#development)

</div>

---

| Audio Engine | Capture & Output | DSP Pipeline | Antarmuka |
| :--- | :--- | :--- | :--- |
| `48 kHz`, `32-bit float`, `480 frames` (`10 ms`) | WASAPI Process Loopback, Physical Mic, Virtual Cable | Lock-free & zero-allocation real-time audio thread | Swiss Industrial Monochrome, 60 FPS Canvas VU & RTA |

---

## Fitur Utama

### Dual-Submix Routing (`STR` & `MON`)
Setiap kanal memiliki dua fader terpisah: **Stream (`STR`)** dengan batang putih solid untuk audiens, dan **Monitor (`MON`)** dengan garis berongga untuk headset Anda. Mendukung hingga **8 kanal aktif** (`+ CH`), `SOLO` khusus monitor tanpa memutus audio ke stream, `LINK` untuk mengunci kedua fader, deteksi game aktif otomatis (**`AUTO`** pada strip `GAME`), serta *auto-reattach* (`AUTO:`) dalam sekitar 2 detik saat aplikasi yang sudah dipetakan dibuka ulang.

### Streaming Voice FX Chain (`MIC`)
Kanal `MIC` dibekali rantai pemrosesan suara real-time zero-allocation yang dapat diakses langsung lewat pintasan `RNNOISE` / `COMP` atau panel `FX`:

```text
MIC IN -> 01 HPF -> 02 RNNoise AI -> 03 Noise Gate -> 04 De-Esser -> 10-Band EQ -> 05 Compressor -> 06 Limiter
```

Panel Voice FX menyediakan **5 preset** (`FLAT / OFF`, `STREAM PRO`, `FAR MIC` untuk mengangkat suara saat mikrofon agak jauh tanpa pecah saat berteriak, `BROADCAST`, dan `NOISY ROOM`) beserta grafik 60 FPS untuk **Compressor Gain Reduction** dan **RNNoise VAD**.

### Sidechain Voice Ducking (`DUCK`)
Kanal aplikasi (`GAME`, `MUSIC`, `DISCORD`, atau kanal tambahan) dapat mengaktifkan **`DUCK`** untuk menurunkan volume latar secara otomatis (`-6`, `-10`, `-14`, atau `-18 dB`) ketika Anda berbicara di `MIC`, lalu memulihkannya dengan mulus saat Anda diam.

### 10-Band Parametric Equalizer (`EQ`)
Tersedia di setiap kanal (`32 Hz - 16 kHz`) dengan kurva interaktif `<canvas>`, **Live 32-bin post-DSP FFT Spectrum RTA**, stepper frekuensi presisi `[-]/[+]` (`Shift+Click` = `1 Hz`), 5 tipe filter (`LS`, `PK`, `HS`, `HP`, `LP`), `Freq / Gain / Q`, `Preamp`, komparasi **`A/B`**, bar 6 preset simetris (`FLAT`, `VOICE`, `PODCAST`, `FPS GAME`, `BASS`, `SOFT BG`), serta bar **`USER`** untuk menyimpan, memuat, menimpa (`OVERWRITE`), dan menghapus preset kustom lintas kanal (maksimal 24 preset di `%APPDATA%\Lunamix\config.json`).

### VST2 / VST3 Plugin Rack (`VST`)
Pasang hingga **4 insert plugin x64 per kanal** dengan pemindaian aman folder standar Windows (`C:\Program Files\Common Files\VST3`, `C:\Program Files\VSTPlugins`, dan lainnya), penambahan folder kustom (`+ FOLDER`), pemilih file langsung (`+ LOAD FILE`), bypass (`ON/BYP`), pengurutan slot (`▲/▼`), kontrol parameter live, serta jendela **`GUI`** native untuk plugin VST2.

### Profil, System Tray & Auto-Start
Konfigurasi fader, mute, solo, Voice FX, EQ, ducking, dan daftar VST tersimpan otomatis per profil (`STREAM`, `GAME`, `VOICE`) ke `%APPDATA%\Lunamix\config.json`. Menutup jendela menyembunyikan Lunamix ke **Windows System Tray** agar routing audio tetap berjalan, dan opsi **`AUTO START`** menjalankan aplikasi langsung ke tray (`--minimized`) saat Windows menyala.

---

## Arsitektur Audio

Seluruh pemrosesan internal distandardisasi pada format **48 kHz, 32-bit float, Stereo**. Thread audio real-time berkomunikasi dengan kontrol UI menggunakan *lock-free SPSC ring buffer* dan variabel atomik tanpa alokasi heap di audio callback.

```mermaid
flowchart LR
  Mic["Physical Mic (WASAPI eCapture)"] --> Ring["Lock-Free SPSC Ring Buffers"]
  Apps["Per-App Loopback (WASAPI PID)"] --> Ring
  Ring --> Mixer["Real-Time Mixer Thread (48 kHz f32, 480 frames)"]
  Mixer --> Dsp["Voice FX + 10-Band EQ + VST2/VST3 + Sidechain Ducking"]
  Dsp --> Mon["MONITOR Bus (Headset)"]
  Dsp --> Str["STREAM Bus (Virtual Cable -> OBS / Discord)"]
  Dsp --> Tel["Telemetry (16 ms) -> 60 FPS Canvas VU / FFT RTA / GR & VAD"]
```

### Struktur Workspace

| Path | Peran |
| :--- | :--- |
| `src-tauri/crates/audio-dsp` | Pure Rust DSP: dual submix mixer, logarithmic gain, 10-band EQ, RNNoise, dynamics, sidechain ducker, FFT spectrum, meter |
| `src-tauri/crates/audio-backend-win` | WASAPI Process Loopback capture, mic input, output stream, jitter buffer, hotplug watcher, Windows autostart |
| `src-tauri/crates/audio-vst-win` | Host VST3 & VST2 (64-bit), scanner folder aman, slot manager, parameter lock-free, editor Win32 native |
| `src-tauri/src` | State engine atomik, command IPC Tauri v2, system tray, persistensi profil JSON |
| `src` | Frontend React 19 + TypeScript + Tailwind CSS (Swiss Industrial Monochrome UI & Canvas 60 FPS) |

---

## Instalasi

### Kebutuhan Sistem & Prasyarat

| Kebutuhan | Status | Keterangan & Tautan |
| :--- | :--- | :--- |
| **Windows 10 (21H2 / Build 20348+) atau Windows 11 (64-bit)** | **Wajib** | Per-app audio capture menggunakan **WASAPI Process Loopback** yang tersedia mulai Windows 10 Build 20348 ke atas. |
| **Microsoft Edge WebView2 Runtime** | **Wajib** | Mesin antarmuka Tauri v2 (sudah bawaan Windows 11). Pengguna Windows 10 dapat mengunduhnya di [Microsoft Edge WebView2](https://developer.microsoft.com/en-us/microsoft-edge/webview2/). |
| **Izin Mikrofon Windows (`Desktop Apps`)** | **Wajib (untuk `MIC`)** | Pastikan **Windows Settings -> Privacy & security -> Microphone -> Let desktop apps access your microphone** aktif (`ON`) agar `MIC`, `RNNOISE`, dan `DUCK` menerima sinyal. |
| **VB-CABLE atau VB-Audio Hi-Fi Cable** | **Wajib untuk OBS / Discord** | Menyalurkan bus **`STREAM`** keluar dari Lunamix ([vb-audio.com/Cable](https://vb-audio.com/Cable/)). Tanpa kabel virtual, Lunamix hanya berfungsi untuk monitoring lokal. Biarkan Default Output Windows tetap pada headset fisik. |
| **Format Audio 48000 Hz (48 kHz)** | **Disarankan** | Selaras dengan engine **48 kHz, 32-bit float** Lunamix untuk mencegah *resampling* berlebih (wajib seragam pada `VB-Audio Hi-Fi Cable`). |
| **Headset / IEM & Mikrofon Fisik** | **Disarankan** | Mencegah suara game/musik dari speaker bocor kembali ke mikrofon saat memakai `RNNOISE`, `FAR MIC`, atau `DUCK`. |
| **Plugin VST3 / VST2 64-bit (`.vst3` / `.dll` x64)** | **Opsional** | Hanya jika menggunakan fitur **`VST` Rack**. Plugin 32-bit (x86) tidak didukung. |

### Langkah Install
1. Unduh installer dari [GitHub Releases](https://github.com/Hytam-Tech/Lunamix/releases/latest):
   - **`Lunamix_0.1.1_x64-setup.exe`** (installer langsung), atau
   - **`Lunamix-v0.1.1-Windows-x64.zip`** (berisi installer + panduan `CARA_PAKAI.txt`).
2. Jalankan `Lunamix_0.1.1_x64-setup.exe`. Jika Windows SmartScreen muncul karena aplikasi belum ditandatangani sertifikat komersial, klik **More info** lalu **Run anyway**.
3. Ikuti wizard hingga selesai dan buka **LUNAMIX**.

---

## Panduan Setup

<details open>
<summary><strong>Skenario A: OBS / Live Streaming (Anti Double Audio)</strong></summary>

1. **Atur OBS agar hanya menerima audio dari Lunamix:**
   - Buka **OBS -> Settings -> Audio**, ubah **Desktop Audio** menjadi **Disabled**.
   - Tambahkan sumber **Audio Input Capture** dan pilih **`CABLE Output (VB-Audio Virtual Cable)`**.
2. **Atur `MASTER BUS` di panel kanan Lunamix:**
   - **MONITOR (`MON`):** Pilih headset Anda (atau biarkan `SYSTEM DEFAULT`). *Catatan: jika Anda hanya menggunakan 1 perangkat output untuk Windows dan Lunamix sekaligus, aktifkan `MUTE` di `MASTER MONITOR` atau turunkan fader `MON` agar tidak mendengar audio ganda.*
   - **STREAM (`STR`):** Pilih **`CABLE Input (VB-Audio Virtual Cable)`**.
3. **Atur strip `MIC` (`MIC IN`):**
   - Pilih mikrofon fisik Anda pada dropdown `MIC`.
   - Aktifkan **`RNNOISE`** dan **`COMP`** di strip, atau klik **`FX`** untuk memilih preset seperti **`STREAM PRO`** atau **`FAR MIC`**.
   - Aktifkan **`MUTE MON`** agar suara Anda tidak memantul ke headset, sementara fader **`STR`** tetap mengirim suara ke OBS.
4. **Sambungkan Game, Discord & Musik:**
   - Buka game Anda: saat mode **`AUTO`** pada strip **`GAME`** aktif (menyala putih secara bawaan), Lunamix mendeteksi dan menyambungkan game yang sedang berjalan secara otomatis (aman tanpa injeksi memori anti-cheat).
   - Jika suatu game atau aplikasi tidak terdeteksi otomatis, klik **`SCAN APPS`** di pojok kanan atas lalu pilih prosesnya secara manual di dropdown **`GAME`**, **`DISCORD`**, **`MUSIC`**, atau tambah strip baru dengan **`+ CH`**.
   - Atur fader **`STR`** untuk audiens dan **`MON`** untuk Anda sendiri; aktifkan **`DUCK`** di kanal Game/Musik bila ingin volume turun otomatis saat Anda berbicara.

> **Auto-Route (`AUTO: ...`):** Setelah Anda memetakan aplikasi ke suatu strip, Lunamix menyimpan nama prosesnya. Saat aplikasi tersebut ditutup lalu dibuka kembali, Lunamix menyambungkannya ulang otomatis dalam sekitar 2 detik.

</details>

<details>
<summary><strong>Skenario B: Memakai Mic FX Lunamix di Discord (Anti Bocor Game & Musik)</strong></summary>

1. **Pastikan Default Output Windows tetap headset atau speaker fisik Anda** (bukan `VB-Audio Cable` / `Hi-Fi Cable`), agar suara sistem tidak masuk ke kabel virtual secara langsung.
2. **Atur Lunamix (disarankan pilih profil `VOICE`):**
   - **MASTER STREAM (`STR`):** Pilih perangkat input virtual Anda (`CABLE Input` atau `Speakers (VB-Audio Hi-Fi Cable)`).
   - **MASTER MONITOR (`MON`):** Pilih headset fisik Anda (atau `MUTE` bila tidak perlu).
   - **Strip `MIC`:** Biarkan **`MUTE STR` mati**, aktifkan **`MUTE MON`**, lalu nyalakan **`RNNOISE`**, **`COMP`**, `FX`, atau `EQ`.
   - **Semua strip lain (`GAME`, `DISCORD`, `MUSIC`, dll.):** Pastikan **`MUTE STR` aktif (putih)** atau biarkan `UNASSIGNED` supaya game dan musik tidak ikut terdengar oleh teman di Discord.
3. **Atur Discord (`User Settings -> Voice & Video`):**
   - **Input Device:** Pilih pasangan output kabel virtual (`CABLE Output` atau `Hi-Fi Cable Output`).
   - **Output Device:** Pilih headset fisik Anda.
   - Matikan **Noise Suppression** (`None`) dan **Automatic Gain Control** (`OFF`) agar pemrosesan Discord tidak bertumpuk dengan `RNNOISE` dan `COMP` Lunamix.
4. **Khusus pengguna VB-Audio Hi-Fi Cable:** Pastikan sample rate pada `Speakers (VB-Audio Hi-Fi Cable)` dan `Hi-Fi Cable Output` di Windows Sound Settings sama-sama **48000 Hz** agar sinkron dengan engine 48 kHz Lunamix.

</details>

---

## Referensi Kontrol

| Kontrol | Lokasi | Fungsi |
| :--- | :--- | :--- |
| **`STR` (Putih Solid)** | Semua Strip & Master | Mengatur volume menuju bus **STREAM** (OBS / Discord). *Double-click* untuk reset ke `0.0 dB`. |
| **`MON` (Garis Berongga)** | Semua Strip & Master | Mengatur volume menuju bus **MONITOR** (headset Anda). *Double-click* untuk reset ke `0.0 dB`. |
| **`RNNOISE` / `COMP` / `FX`** | Strip `MIC` | Pintasan cepat AI noise cancellation & kompresor, serta modal **Streaming Voice FX Chain** (6 modul DSP + 5 preset + telemetry GR & VAD). |
| **`DUCK` / `-10 DB`** | Strip Aplikasi | Sidechain Voice Ducking otomatis saat `MIC` aktif. Klik tombol dB untuk mengganti kedalaman (`-6 / -10 / -14 / -18 dB`). |
| **`MUTE STR` / `MUTE MON`** | Semua Strip | Mematikan audio kanal pada bus Stream atau Monitor secara terpisah. |
| **`SOLO`** | Semua Strip | Mengisolasi kanal ke **MONITOR** saja untuk pengecekan tanpa memutus audio ke **STREAM**. |
| **`LINK`** | Semua Strip | Mengunci fader `STR` dan `MON` agar bergerak bersamaan. |
| **`EQ`** | Semua Strip | Membuka **10-Band Parametric Equalizer** (`32 Hz - 16 kHz`, stepper `[-]/[+]` Hz, kurva `<canvas>`, Live 32-bin FFT RTA, `A/B`, 6 preset pabrik, dan preset kustom **`USER`**). |
| **`VST`** | Semua Strip | Membuka **VST2 / VST3 Plugin Rack** (maks 4 insert x64, scan folder, `+ FOLDER`, `+ LOAD FILE`, reorder, bypass, parameter live, `GUI` VST2). |
| **`AUTO`** | Strip `GAME` | Mendeteksi & menyambungkan game aktif secara otomatis (~2 detik, aman untuk anti-cheat). Memilih aplikasi manual atau via `SCAN APPS` akan mengambil alih kontrol secara langsung. |
| **`SCAN APPS`** | Top Bar | Memindai ulang seluruh sesi audio Windows yang aktif sebagai fallback manual apabila aplikasi tidak terdeteksi otomatis. |
| **`LIMITER -0.5 DB`** | Master Bus | Soft limiter master untuk mencegah clipping (`> -0.5 dBFS`). |
| **`AUTO START`** | Top Bar | Menjalankan Lunamix otomatis tersembunyi ke System Tray (`--minimized`) saat login Windows. |
| **`STREAM` / `GAME` / `VOICE`** | Top Bar | Beralih profil mixer yang tersimpan otomatis ke `%APPDATA%\Lunamix\config.json`. |
| **Rename / `+ CH` / `×`** | Strip Header & Top Bar | *Double-click* nama strip untuk rename; klik `+ CH` untuk menambah hingga 8 kanal; klik `×` pada strip tambahan untuk menghapus. |
| **System Tray (`X`)** | Window & Tray | Tombol `X` menutup UI WebView2 ke System Tray untuk memangkas pemakaian RAM latar belakang sementara mesin audio Rust tetap berjalan aktif. Klik ikon tray untuk membuka UI kembali, atau klik kanan -> **`QUIT LUNAMIX`** untuk keluar penuh. |

---

## Development

### Prasyarat Build
- Node.js (npm)
- Rust toolchain `1.85+` (`cargo`, `rustup`)
- Prasyarat build Tauri v2 di Windows (MSVC / MinGW toolchain sesuai target Rust lokal & WebView2)

### Perintah PowerShell

```powershell
# Install dependensi frontend
npm install

# Jalankan mode development (Vite + Tauri)
npm run tauri dev

# Verifikasi Rust workspace (lint ketat & seluruh unit test)
cd src-tauri
cargo check --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cd ..

# Verifikasi frontend & build installer NSIS produksi
npm run typecheck
npm run build
npm run tauri build
```
