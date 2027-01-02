# cc-r (Claude-Rust)

Aplikasi desktop ringan berbasis **Rust + GTK3 + WebKit2GTK** untuk memakai
Claude.ai dengan manajemen banyak akun di balik satu jendela chat dan alur
**workspace-only**.

> **Status:** `v0.1.1` — **beta** (repo publik:
> [WALKOER44/cc-r](https://github.com/WALKOER44/cc-r)).
> Rencana platform: **Linux, Windows, macOS**; beta berjalan **Linux dulu**
> (implementasi saat ini GTK3 + WebKit2GTK). Fitur dapat berubah — lihat
> [CHANGELOG.md](CHANGELOG.md) untuk riwayat update dan rollback.

---

## Apa ini?

Satu aplikasi chat Claude di desktop. Di belakang layar aplikasi menyimpan pool
akun (cookies sesi `claude.ai`), memilih akun yang masih bisa dipakai, dan
berpindah akun dengan cepat.

Mulai `v0.1.1` aplikasi **tidak lagi memindahkan transkrip chat lintas akun**
(hot-swap/session-follow). Konteks pekerjaan sekarang tinggal di **workspace
folder** milik operator:

1. Proyek disimpan di sebuah folder workspace (mis. folder `a`).
2. Saat masuk sesi baru (`/new`), aplikasi menanyakan mau memakai workspace mana
   atau memakai **default workspace**.
3. Di root workspace otomatis ada file `RINGKASAN_WORKSPACE.txt` berisi ringkasan
   proyek + blok info otomatis (`CR-AUTO`) yang di-update setiap ada perubahan
   file.
4. Kalau akun 1 kena limit, ganti ke akun 2 → masuk workspace yang sama → minta
   "lanjut" → AI membaca `RINGKASAN_WORKSPACE.txt` + file proyek lalu lanjut
   kerja tanpa diminta mengulang.

---

## Fitur

### 1. Workspace-only + ringkasan otomatis
- Workspace aktif disimpan di `localStorage` (`cr_workspace`), daftar workspace
  di `cr_projects`; bisa dipilih lewat modal **Workspace** (`Ctrl+O`) atau
  tombol **Pilih workspace**.
- **Pop up pilih workspace:** otomatis muncul saat buat sesi baru (klik
  **New chat** / masuk `/new`) dan setelah ganti akun (switch/rotate/farm
  selalu mendarat di `/new`). Isinya *"Mau pakai workspace mana?"* dengan
  tombol **Pakai default (tanya jawab biasa)** atau pilih workspace lain /
  tambah folder. Bisa ditutup dengan `ESC` tanpa memblokir chat.
- **Workspace menyatu dengan dock kanan-bawah (liquid glass):** tombol
  `📁 <nama workspace>` duduk sejajar di dalam pill kaca transparan yang sama
  dengan **Theme**, **Skill**, dan **Akun** (klik atau `Ctrl+O` untuk ganti
  workspace); teks `nlw_24 AKA Jayyo` tampil di atas pill dengan path workspace
  kecil di bawahnya. Posisi cluster dihitung otomatis dari form composer +
  footer Claude dan panel Theme/Skill selalu diletakkan di atas cluster, jadi
  tidak ada yang saling menimpa. Ganti tema sekarang instan (update CSS vars
  + class aktif tanpa rebuild daftar tema). Panel Skill hanya berisi daftar
  skill aktif.
- **Tema foto (wallpaper):** katalog berisi 11 tema wallpaper 1920x1080
  (9 koleksi `nlw_24 AKA Jayyo` + 2 baru dari WallpaperWaifu: **Green
  Butterfly** dan **Gentle Breeze**), di-embed sebagai data URI di
  `assets/theme_catalog.json`. Tema animasi CSS (`Aurora Borealis`,
  `Synthwave Sunset`, `Nebula Drift`, `Sakura Dusk`) dan tema video
  (`Maomao Hypnotic`) sudah dihapus — tidak ada runtime `<video>`/GStreamer.
  **Ringan & cepat:** katalog yang disuntik ke halaman hanya metadata + thumbnail
  WebP kecil (~64 KB); gambar wallpaper WebP penuh (1600×900/1920×1080) baru
  diambil dari Rust (`assets/theme_walls.json`) saat tema dipilih, lalu
  di-cache di memori. Daftar tema memakai thumbnail 256×144, bukan gambar full.
  Wallpaper dipasang full-bleed sampai bawah: `--cds-page-bg`/`--cds-ground`/
  `--cds-ground-fill`/`--cds-scroll-fade-strip-color` transparan saat wallpaper
  aktif sehingga tidak ada band gelap di area dock/composer.
- **Tool lokal (`<cr-tool>`) tahan lama & aman:** parser JSON menormalkan kutip
  melengkung/fence/trailing comma; `cleanChatUI` tidak menyembunyikan jawaban
  final; rantai tool dibatasi 4 ronde / 60 detik lalu otomatis kirim ringkasan
  (follow-up `thinking_mode=off`, `effort=low`), dengan pill progress di layar
  dan streaming SSE follow-up (UUID di-rewrite per-event).
- `RINGKASAN_WORKSPACE.txt` di root workspace dibuat & di-update otomatis
  (`CR-AUTO:START` … `CR-AUTO:END`): lokasi, jumlah file/folder, isi utama,
  file terakhir berubah. Bagian manual (`Tentang`, `Status Pekerjaan`,
  `File Penting`) dipertahankan.
- Saat mengirim pesan, ringkasan workspace + probe bridge lokal disuntik ke
  prompt. Kalau user bilang "lanjut"/"lanjutkan", AI langsung melanjutkan dari
  ringkasan dan file di workspace (op `read`/`list`/`exec`).
- Workspace default adalah folder aktif saat ini; proyek bisa dipindah/dipilih
  kapan saja tanpa reload.

### 2. Switch akun cepat tanpa beban transkrip
- Switch manual (`switch`), rotasi otomatis (`rotate`), akun limit, dan akun
  hasil farm berjalan lewat satu jalur: `finish_pending_switch` →
  `apply_cookies_fast` → buka `https://claude.ai/new`.
- Tidak ada capture memori, rewrite URL fetch/XHR, pre-create conversation,
  atau handoff transkrip ke DB saat switch — sehingga perpindahan akun instan.
- Cookie Cloudflare (`cf_clearance`, `__cf_bm`, `_cfuvid`, `__Host-Http-ant_t*`)
  dipertahankan dari `last_good_cf`; cookie auth lama diganti cookie target dan
  `lastActiveOrg` diisi org akun target.

### 3. Auto-skip verifikasi Cloudflare
- Deteksi halaman challenge (title "Just a moment...", iframe Turnstile) di
  `ui_inject.js`.
- Kalau macet >6 detik di `/new` atau `/chat`, UI mengirim `cf_stuck` ke Rust
  dan tetap reload path yang sama.
- Rust menjalankan helper `scripts/first_login.py --mode cf` dengan User-Agent
  yang sama dengan WebView → mendapat `cf_clearance` segar untuk IP + UA
  tersebut, lalu hanya cookie CF yang di-apply.

### 4. Pool akun & farm otomatis
- Login akun temp lewat magic link (email temp) di WebView worker tersembunyi;
  onboarding diselesaikan otomatis; cookies masuk pool.
- **Farm batch** (1–30 akun, antrean otomatis) masuk antrean rotate.
- Akun aktif ditandai `limited` saat kena batas; rotasi memilih kandidat pool
  berikutnya, dan farm akun baru bila pool habis.

### 5. Asisten dengan akses PC lokal (`<cr-tool>`)
- Prompt pack (`assets/prompt_pack.js`) mengaktifkan protokol `<cr-tool>`:
  model dapat meminta operasi lokal (`list`, `read`, `write`, `append`, `edit`,
  `mkdir`, `remove`, `move`, `exec`, `sysinfo`, `info`, `summary`) yang
  dijalankan Rust di mesin pengguna dan hasilnya dikirim balik ke percakapan.
- Penjaga refusal (bilingual `REFUSAL_RE`) menahan stream yang berisi penolakan
  akses, lalu mengulang dengan instruksi koreksi (`WAJIB DIPATUHI`) dan
  menyertakan hasil probe bridge lokal.

### 6. Riwayat lokal (tanpa UI sesi)
- Semua percakapan tercatat di database SQLite lokal (`claude_rust.db`) sebagai
  arsip.
- **UI Sesi Tersimpan sudah dihapus** — tidak ada drawer/baris sesi di panel
  Skill maupun tombol sesi di layar. Konteks lanjut antar akun sepenuhnya lewat
  workspace + `RINGKASAN_WORKSPACE.txt`.

### 7. Infrastruktur
- **SQLite WAL** (`src/db.rs`): profiles, conversations, messages; semua IO di
  thread DB terpisah.
- **IP guard Cloudflare WARP**: thread background memeriksa `warp-cli status`
  berkala dan menyambung ulang otomatis.
- **Proxy lokal**: helper Python memakai proxy HTTP lokal (default
  `http://127.0.0.1:40000`) agar IP keluar sama dengan WebView.

---

## Arsitektur singkat

```
┌────────────────────────────── WebView utama (GTK/WebKit2GTK) ──────────────────────────────┐
│  claude.ai  +  inject: assets/ui_inject.js (UI, selector workspace, summary, stream guard)  │
│               assets/prompt_pack.js (system prompt pack, REFUSAL_RE, skill <cr-tool>)      │
└───────────────▲──────────────────────────────────────────────────────┬─────────────────────┘
                │ inject/eval (eval)                                   │ script message "cr"
                │                                                      ▼
┌─────────────────────────────── Proses Rust (src/main.rs) ──────────────────────────────────┐
│  AppState: pool akun, cookie manager, flags, last_good_cf, native_ua                        │
│  handle_action / on_message: switch, rotate, farm, cf_stuck, fs_tool                        │
│  fast switch: request_switch_handoff → finish_pending_switch → apply_cookies_fast           │
│  CF refresh: spawn_cf_refresh → python3 scripts/first_login.py --mode cf --ua <UA>         │
│  tools.rs: eksekusi <cr-tool> di filesystem/shell lokal + RINGKASAN_WORKSPACE.txt          │
│  db worker (thread): src/db.rs → SQLite WAL claude_rust.db                                 │
│  worker WebView tersembunyi (farm_view) + ui_worker.js untuk login/onboarding/farm         │
└───────────────┬──────────────────────────────────────────────────────┬─────────────────────┘
                │                                                      │
        Python helper (Patchright/Chromium)                   WARP / proxy lokal
        scripts/first_login.py                                (IP guard)
```

### Modul
| Path | Isi |
|---|---|
| `src/main.rs` | UI GTK, WebView, state machine, fast switch, CF refresh, action/message router |
| `src/db.rs` | SQLite: profiles, conversations, messages (arsip sesi) |
| `src/net.rs` | HTTP helper (login magic link, transcript) |
| `src/store.rs` | Baca/tulis akun, settings, memori, profil |
| `src/tools.rs` | Implementasi tool lokal `<cr-tool>` (fs/shell/sysinfo/summary) |
| `assets/ui_inject.js` | Injeksi UI utama: selector workspace, summary block, stream guard, refusal retry, challenge CF |
| `assets/ui_worker.js` | Worker tersembunyi: login temp, onboarding, farm |
| `assets/prompt_pack.js` | Prompt pack, `REFUSAL_RE`, skill `akses_pc` |
| `assets/ui_style.css` | Tema & styling injeksi UI |
| `assets/theme_catalog.json` | Katalog tema |
| `scripts/first_login.py` | Helper login magic-link + mode `--mode cf` (refresh `cf_clearance`) |
| `scripts/build_appimage.sh` | Build AppImage ke `dist/` |
| `scripts/install_warp.sh` | Install & connect Cloudflare WARP |
| `scripts/run.sh` | Jalankan dari source |
| `CHANGELOG.md` | Riwayat update per versi (untuk rollback) |

---

## Jalankan dari source

Prasyarat: Rust toolchain, `libwebkit2gtk-4.1`, GTK3, Python 3 + `patchright`
(`pip install patchright && patchright install chromium`), Cloudflare WARP
(`warp-cli`), dan Xvfb (opsional untuk worker headless).

```bash
# build
cargo build --release

# jalankan (default data root = folder project via launcher)
./target/release/claude-rust

# atau lewat launcher
~/.local/bin/claude-rust
```

Variabel lingkungan penting:
- `CLAUDE_RUST_DATA=/path` — lokasi data runtime (default `./data` untuk
  `scripts/run.sh`; launcher memakai folder project)
- `CLAUDE_RUST_CONSOLE=1` — tampilkan log console JS WebView ke stdout
- `CR_CF_UA=1` — paksa WebView memakai UA dari `cf_bundle.json`
- `CR_PROXY` — proxy untuk helper Python (default `http://127.0.0.1:40000`)

> Catatan: kalau shell memuat `HTTP_PROXY`/`HTTPS_PROXY` untuk WebView, bersihkan
> dulu saat launch (`env -u http_proxy -u https_proxy -u HTTP_PROXY -u
> HTTPS_PROXY -u all_proxy -u ALL_PROXY -u no_proxy -u NO_PROXY ...`) supaya
> Cloudflare challenge tidak loop.

### AppImage

```bash
./scripts/build_appimage.sh
./dist/Claude-Rust-0.1.1-x86_64.AppImage
```

- Butuh `libwebkit2gtk-4.1` + GTK3 dari sistem (tidak dibundel).
- `CR_GPU=1` untuk memaksa GPU compositing; default software rendering.
- GTK single-instance: menjalankan instance kedua hanya memfokuskan window lama.

### Platform

- **Linux** — didukung sekarang (beta, GTK3 + WebKit2GTK).
- **Windows / macOS** — direncanakan (`v0.3.0+`), memerlukan port layer
  WebView (WebView2 / WKWebView).

---

## Data lokal (TIDAK ikut di-commit)

Semua file berikut di-ignore lewat `.gitignore` dan **tidak boleh** masuk repo:

| File | Isi |
|---|---|
| `accounts.json` | Pool akun + cookies sesi (rahasia) |
| `cf_bundle.json`, `cf_cookies.json` | Cookie Cloudflare |
| `profiles/` | Profil & cookies per akun |
| `claude_rust.db*` | Database SQLite (riwayat chat) |
| `memory.json`, `last_chat.json` | Memori & chat terakhir |
| `recipe.json` | Rekaman langkah onboarding |
| `data/`, `.webview/`, `prds/`, `build/`, `dist/`, `target/` | Data runtime, cache WebKit, hasil build |

---

## Tahap pengembangan / roadmap

### v0.1.1 — workspace-only + fast switch (sekarang)
- [x] Hapus hot-swap/session-follow (`apply_cookies_hot`, rewrite fetch/XHR,
      pre-create conversation, `session_alias`, injeksi memori lintas akun)
- [x] Switch cepat lewat satu jalur `finish_pending_switch` → `apply_cookies_fast`
- [x] `RINGKASAN_WORKSPACE.txt` auto-update + migrasi dari `.md`
- [x] Selector workspace saat awal sesi baru (`/new`) + opsi pakai default
- [x] Fix "Thinking stuck" (`startGuard` enqueue SSE, `syntheticValidSse`)
- [x] Auto-skip Cloudflare challenge (`cf_stuck` → `first_login.py --mode cf`)
- [x] Repo publik `WALKOER44/cc-r`, README + CHANGELOG

### v0.2.0 — rencana
- [ ] Migrasi UI injeksi ke build asset terpisah (minify / sourcemap)
- [ ] Websocket/SSE keepalive monitor + auto-retry tanpa kehilangan draft pesan
- [ ] Mode terapung / tray + shortcut global
- [ ] Konfigurasi profil proxy per akun (tidak satu WARP global)
- [ ] Test otomatis: unit test `db.rs`, integration test switch cepat + workspace summary

### v0.3.0+ — ide
- [ ] Plugin/tool tambahan selain `<cr-tool>` (mis. screenshot, clipboard, window)
- [ ] Enkripsi at-rest untuk `accounts.json` / cookies
- [ ] Dukungan Windows/macOS (port WebKit/WebView2/WKWebView)
- [ ] Publish AppImage + auto-update
