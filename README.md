# Claude (Rust)

Aplikasi desktop ringan berbasis **Rust + GTK3 + WebKit2GTK** untuk memakai
Claude.ai di Linux, dengan manajemen banyak akun di balik satu jendela chat.

> **Status:** `v0.1.0` — **early beta internal** (dipakai sendiri oleh pemilik
> repo). Belum stabil untuk publik: beberapa fitur masih dalam tahap
> penyempurnaan (lihat [Tahap pengembangan](#tahap-pengembangan--roadmap)).
> Repo ini **private** dan memuat otomasi yang bergantung pada akun milik
> operator sendiri — jangan dijadikan acuan penggunaan yang melanggar ketentuan
> layanan pihak mana pun.

---

## Apa ini?

Satu aplikasi chat Claude di desktop. Di belakang layar aplikasi menyimpan pool
akun (cookies sesi `claude.ai`), memilih akun yang masih bisa dipakai, dan
melakukan **hot-swap** kredensial tanpa menutup atau me-reload halaman chat:
jendela, tab, dan percakapan yang sedang terbuka tidak berubah — hanya identitas
akunnya yang berganti.

Semua percakapan dari semua akun **digabung ke satu database SQLite lokal**
(`claude_rust.db`), sehingga sesi lama tetap bisa dilihat dan dilanjutkan
memakai akun mana pun yang masih tersedia.

---

## Fitur

### 1. Hot-swap akun tanpa reload (alur ala Antigravity)
- Credential (cookie sesi) diganti langsung di `CookieManager` WebKit lewat
  `apply_cookies_hot` / `finish_pending_switch`.
- Cookie Cloudflare (`cf_clearance`, `__cf_bm`, `_cfuvid`, `__Host-Http-ant_t*`)
  dipertahankan dari `last_good_cf`; cookie auth lama dihapus lebih dulu.
- Request API di halaman yang masih hidup di-rewrite otomatis dari
  `org_uuid`/`conversation_uuid` akun lama ke akun baru; `parent_message_uuid`,
  `turn_message_uuids`, dan `completion_request_id` di-reset untuk turn pertama.
- Switch manual (`switch`), rotasi otomatis (`rotate`), limit akun, dan akun baru
  hasil farm berjalan lewat jalur yang sama.
- Fallback reload + handoff hanya dipakai kalau target tidak eligible untuk
  hot-swap (mis. halaman bukan `/new` atau `/chat/...`).

### 2. Unified history lintas akun
- Tabel `conversations` punya `group_id` yang menautkan percakapan lama dan
  percakapan baru hasil hot-swap (`link_conversations`, aksi `session_alias`).
- Drawer **Sesi Tersimpan** menampilkan satu baris per sesi logis (bukan per
  akun) beserta daftar akun yang pernah memakainya; default mode
  **"Lanjut di akun aktif"**.
- `session_detail` / `resolve_context` menggabungkan dan men-dedupe pesan lintas
  akun. Sesi milik akun yang sudah limit tetap bisa dilanjutkan oleh akun aktif.

### 3. Auto-skip verifikasi Cloudflare
- Deteksi halaman challenge (title "Just a moment...", iframe Turnstile) di
  `ui_inject.js`.
- Kalau macet >6 detik di `/new` atau `/chat`, UI mengirim `cf_stuck` ke Rust
  (tidak lagi melempar paksa ke `/login`) dan tetap reload path yang sama.
- Rust menjalankan helper `scripts/first_login.py --mode cf` (Chromium
  Patchright headless lewat proxy WARP lokal) dengan User-Agent yang sama
  dengan WebView → mendapat `cf_clearance` segar untuk IP + UA tersebut.
- Hanya cookie CF yang di-apply (cookie sesi tidak disentuh), halaman langsung
  di-reload masuk chat.

### 4. Pool akun & farm otomatis
- Login akun temp lewat magic link (email temp) di WebView worker tersembunyi;
  onboarding diselesaikan otomatis; cookies masuk pool.
- **Farm batch** (1–30 akun, antrean otomatis) masuk antrean rotate.
- Akun aktif ditandai `limited` saat kena batas; rotasi memilih kandidat pool
  berikutnya, dan farm akun baru bila pool habis.

### 5. Memori & handoff lintas akun
- Memori percakapan (`memory.json`) dan ringkasan sesi disuntik ke prompt saat
  pindah akun, sehingga konteks tidak hilang.
- Rehidrasi pesan + snapshot handoff atomik (`UNIQUE(conversation_id, hash)`).

### 6. Asisten dengan akses PC lokal (`<cr-tool>`)
- Prompt pack (`assets/prompt_pack.js`) mengaktifkan protokol `<cr-tool>`:
  model dapat meminta operasi lokal (`list`, `read`, `write`, `append`, `edit`,
  `mkdir`, `remove`, `move`, `exec`, `sysinfo`, `info`) yang dijalankan Rust di
  mesin pengguna dan hasilnya dikirim balik ke percakapan.
- Penjaga refusal (bilingual `REFUSAL_RE`) menahan stream yang berisi penolakan
  akses, lalu mengulang dengan instruksi koreksi (`WAJIB DIPATUHI`) dan
  menyertakan hasil probe bridge lokal.

### 7. Infrastruktur
- **SQLite WAL** (`src/db.rs`): profiles, conversations, messages, handoff
  snapshots; semua IO di thread DB terpisah.
- **IP guard Cloudflare WARP**: thread background memeriksa `warp-cli status`
  berkala dan menyambung ulang otomatis.
- **Proxy lokal**: helper Python memakai proxy HTTP lokal (default
  `http://127.0.0.1:40000`) agar IP keluar sama dengan WebView.

---

## Arsitektur singkat

```
┌────────────────────────────── WebView utama (GTK/WebKit2GTK) ──────────────────────────────┐
│  claude.ai  +  inject: assets/ui_inject.js (UI, hot-swap, stream guard, drawer sesi)       │
│               assets/prompt_pack.js (system prompt pack, REFUSAL_RE, skill <cr-tool>)      │
└───────────────▲──────────────────────────────────────────────────────┬─────────────────────┘
                │ inject/eval (eval)                                   │ script message "cr"
                │                                                      ▼
┌─────────────────────────────── Proses Rust (src/main.rs) ──────────────────────────────────┐
│  AppState: pool akun, cookie manager, flags, last_good_cf, native_ua                        │
│  handle_action / on_message: switch, rotate, session_alias, cf_stuck, fs_tool              │
│  hot-swap: apply_cookies_hot · finish_pending_switch · hot_switch_apply                    │
│  CF refresh: spawn_cf_refresh → python3 scripts/first_login.py --mode cf --ua <UA>         │
│  tools.rs: eksekusi <cr-tool> di filesystem/shell lokal                                    │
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
| `src/main.rs` | UI GTK, WebView, state machine, hot-swap, CF refresh, action/message router |
| `src/db.rs` | SQLite: profiles, conversations (`group_id`), messages, handoff, `link_conversations` |
| `src/net.rs` | HTTP helper (login magic link, transcript) |
| `src/store.rs` | Baca/tulis akun, settings, memori, profil |
| `src/tools.rs` | Implementasi tool lokal `<cr-tool>` (fs/shell/sysinfo) |
| `assets/ui_inject.js` | Injeksi UI utama: drawer sesi, hot-swap fetch/XHR, stream guard, refusal retry, challenge CF |
| `assets/ui_worker.js` | Worker tersembunyi: login temp, onboarding, farm |
| `assets/prompt_pack.js` | Prompt pack, `REFUSAL_RE`, skill `akses_pc` |
| `assets/ui_style.css` | Tema & styling injeksi UI |
| `assets/theme_catalog.json` | Katalog tema |
| `scripts/first_login.py` | Helper login magic-link + mode `--mode cf` (refresh `cf_clearance`) |
| `scripts/build_appimage.sh` | Build AppImage ke `dist/` |
| `scripts/install_warp.sh` | Install & connect Cloudflare WARP |
| `scripts/run.sh` | Jalankan dari source |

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

### AppImage

```bash
./scripts/build_appimage.sh
./dist/Claude-Rust-0.1.0-x86_64.AppImage
```

- Butuh `libwebkit2gtk-4.1` + GTK3 dari sistem (tidak dibundel).
- `CR_GPU=1` untuk memaksa GPU compositing; default software rendering.
- GTK single-instance: menjalankan instance kedua hanya memfokuskan window lama.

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

### v0.1.0 — early beta internal (sekarang)
- [x] Pool akun + login magic link + farm batch di worker tersembunyi
- [x] Switch / rotate manual & otomatis, limit detection, WARP IP guard
- [x] SQLite WAL + profiles + memory + handoff lintas akun
- [x] Injeksi prompt pack, refusal guard, protokol `<cr-tool>` (akses PC lokal)
- [x] Hot-swap kredensial tanpa reload (rewrite fetch/XHR di halaman hidup)
- [x] Unified history: `group_id`, drawer sesi multi-akun, mode lanjut di akun aktif
- [x] Auto-skip Cloudflare challenge (`cf_stuck` → `first_login.py --mode cf`)
- [ ] **Stabilisasi stream chat**: perbaiki kasus UI tertahan di "Thinking…" saat
      stream SSE lama / tidak ada token masuk (fokus perbaikan berikutnya)
- [ ] Timeout & deteksi stall untuk setiap request `/completion`
- [ ] Rapikan warning compiler + hapus arm duplikat
- [ ] Rebuild & distribusi AppImage untuk v0.1.0 stabil

### v0.2.0 — rencana
- [ ] Migrasi UI injeksi ke build asset terpisah (minify / sourcemap)
- [ ] Websocket/SSE keepalive monitor + auto-retry tanpa kehilangan draft pesan
- [ ] Sinkronisasi sesi antar akun dua arah (background sync lebih hemat)
- [ ] Mode terapung / tray + shortcut global
- [ ] Konfigurasi profil proxy per akun (tidak satu WARP global)
- [ ] Test otomatis: unit test `db.rs`, integration test hot-swap & session alias

### v0.3.0+ — ide
- [ ] Plugin/tool tambahan selain `<cr-tool>` (mis. screenshot, clipboard, window)
- [ ] Enkripsi at-rest untuk `accounts.json` / cookies
- [ ] Dukungan macOS/Windows (port WebKit/WebView2)
- [ ] Publish AppImage + auto-update

---

## Keamanan & etika

- Repo ini **private** karena kode berisi otomasi akun temp, manipulasi prompt,
  dan penyimpanan cookie sesi. Jangan menambahkan `accounts.json`, cookie, atau
  database ke dalam commit.
- Gunakan hanya dengan akun yang Anda miliki / kelola sendiri dan patuhi
  ketentuan layanan yang berlaku serta hukum setempat.
- Laporan bug / saran: buka issue di repo ini (private) atau hubungi pemilik
  repo (`WALKOER44`).
