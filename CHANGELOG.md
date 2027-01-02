# Changelog

Semua perubahan penting dicatat di file ini. Format mengikuti
[Keep a Changelog](https://keepachangelog.com/) dan penomoran versi SemVer.

## [Unreleased] — 2027-01-02

### Fixed — chat & tool
- **Wallpaper full-bleed sampai bawah:** saat tema wallpaper aktif, variabel
  `--cds-page-bg`, `--cds-ground`, `--cds-ground-fill`, dan
  `--cds-scroll-fade-strip-color` dibuat `transparent` (sebelumnya opaque
  `t.bg`/`t.surface` dipakai `._lvj0q:before/after` dan fade strip di bawah
  dock/composer), plus rule eksplisit `._lvj0q:before/after{background:transparent}`.
- **Jawaban final tidak lagi ter-hide `cleanChatUI`:** bubble assistant yang
  berisi jawaban + blok `<cr-tool>` hanya di-hide jika benar-benar murni tool
  (`toolResidual()`); tag tool di text node dibuang (`stripToolTextNodes()`),
  heading `Claude responded: <jawaban>` tidak lagi dianggap label intermediate
  (hanya label-only yang di-hide).
- **Tool JSON tahan kutip melengkung:** `sanitizeToolJson()`/`parseToolJsonBody()`
  menormalkan kutip `“ ” ‘ ’`, zero-width, full-width `{}``:``,`, fence
  markdown, dan trailing comma; parser gagal → pesan error valid via SSE
  sintetis (tidak lagi menggantung / blank).
- **Batas tool biar tidak "mikir" lama:** `MAX_TOOL_ROUNDS` 6 → 4 dan
  `TOOL_TOTAL_BUDGET_MS` 60 detik; lewat batas → langsung kirim ringkasan
  hasil tool (`summarizeToolRun()` via `syntheticValidSse`), follow-up memakai
  `thinking_mode=off`, `effort=low`, timeout tool 65 detik.
- **Progress pill:** `#cr-tool-prog` menampilkan status tool berjalan di atas
  layar dan hilang otomatis saat jawaban final/error.
- **Streaming follow-up:** `streamRewrittenResponse()` me-rewrite UUID SSE
  per-event secara on-the-fly (tidak lagi buffer penuh), `classifyToolStart`
  tidak menunggu 260 karakter.

### Performance — tema lebih ringan & cepat
- **Lazy-load wallpaper:** katalog yang diinjeksi ke setiap halaman turun dari
  ~1,99 MB menjadi ~64 KB (metadata + thumbnail WebP 256×144). Data wallpaper
  penuh (WebP q80, 1600×900/1920×1080) dipisah ke `assets/theme_walls.json`
  dan dikirim Rust lewat pesan `theme_wall` saat tema dipilih, lalu di-cache
  di memori (`window.__crThemeWall`, `_wallAsked`). Perubahan tema instan
  (thumbnail langsung tampil, wallpaper penuh menyusul).
- **Gambar dioptimalkan:** semua wallpaper dikonversi JPEG → WebP (total
  1,45 MB → ~0,94 MB); panel Theme memakai thumbnail kecil (total ~44 KB)
  sehingga tidak mendekode 11 gambar full-res saat dibuka.
- `src/main.rs`: tambah `theme_wall_uri()` + handler pesan `theme_wall`.
- **Binary lebih kencang:** `[profile.release]` di `Cargo.toml` — `opt-level=3`, `lto="thin"`, `codegen-units=1`, `strip=true` (binary 5,9 MB → 5,2 MB).

## [Unreleased] — 2027-01-01

### Changed — tema foto only (tanpa animasi CSS / video)
- **Dihapus:** tema animasi CSS `fx-aurora` (Aurora Borealis),
  `fx-synthwave` (Synthwave Sunset), `fx-nebula` (Nebula Drift),
  `fx-sakura` (Sakura Dusk), dan tema video `vid-maomao` (Maomao Hypnotic)
  beserta runtime `<video>`, `EFFECT_CSS`, `dataUriToBlobUrl`,
  `ensureWallVideo`/`removeWallVideo`, dan guard `window.__CR_VIDEO_OK`.
- **Ditambah:** 2 tema foto 1920x1080 dari WallpaperWaifu —
  `wp-green-butterfly` (Green Butterfly) dan `wp-gentle-breeze`
  (Gentle Breeze); katalog sekarang 11 tema wallpaper foto (9 koleksi +
  2 baru), semuanya data URI JPEG di `assets/theme_catalog.json`.
- **Dibersihkan:** injeksi `GST_PLUGIN_PATH`/`__CR_VIDEO_OK` di `src/main.rs`,
  export `GST_PLUGIN_PATH` di wrapper `~/.local/bin/claude-rust`, CSS
  `.cr-th-vid`/`.cr-th-fx-*`, serta file `assets/wallpapers/video-butterfly.*`.

## [0.1.1] — 2027-01-01

### Changed — workspace-only, hapus session-follow lintas akun
- **Dihapus:** hot-swap/session-follow — `apply_cookies_hot`,
  `delete_cookie_next_hot`, `add_cookie_next_hot`, `HotSnapshot`,
  `hot_snapshot`, `hot_switch_eligible`, `hot_switch_apply`,
  `chat_conv_from_uri` di `src/main.rs`; handler `session_alias` di
  `on_message`; rewrite URL fetch/XHR dan pre-create conversation di
  `assets/ui_inject.js`; injeksi `memoryBlock`/`continuationBlock`/`catalogBlock`
  ke prompt completion.
- **Switch cepat:** `start_switch` tidak lagi capture memori; `request_switch_handoff`
  langsung `finish_pending_switch`; switch/rotate/farm selalu memakai
  `apply_cookies_fast(..., "https://claude.ai/new")` + `lastActiveOrg` target,
  tanpa handoff transkrip / DB.
- **Workspace summary:** `SUMMARY_FILE` menjadi `RINGKASAN_WORKSPACE.txt`
  (auto-migrasi rename dari `RINGKASAN_WORKSPACE.md` saat summary dibuat).
  Ringkasan + blok `CR-AUTO` disuntik ke prompt; perintah "lanjut" diarahkan
  membaca ringkasan + file workspace.
- **Pop up pilih workspace:** otomatis muncul saat buat sesi baru (`/new`) dan
  setelah ganti akun (switch/rotate/farm → `/new`) berkat watcher cepat 700ms;
  judul *"Mau pakai workspace mana?"* — tombol **Pakai default (tanya jawab
  biasa)** (`workspacePath` aktif) atau pilih workspace lain / tambah folder;
  bisa ditutup dengan `ESC`. Dipicu juga lewat `window.__crAskWorkspace()`.
- **UI dirapikan:** workspace digabung ke dock kanan-bawah bergaya liquid
  glass — tombol `📁 <nama workspace>` sejajar di dalam pill kaca yang sama
  dengan Theme, Skill, dan Akun; teks `nlw_24 AKA Jayyo` + path workspace
  tampil di atas pill. Posisi cluster dihitung dinamis terhadap form composer &
  footer Claude, dan panel Theme/Skill mengikuti tinggi cluster sehingga tidak
  menimpa header. Ganti tema dioptimalkan: CSS tema di-cache, baris aktif cukup
  toggle class (tanpa rebuild list), pencarian di-debounce, style tidak lagi
  memicu reflow daftar. Opsi workspace & sesi dihapus dari panel Skill;
  drawer/tombol **Sesi Tersimpan** dihapus total dari UI.
- **Prompt "lanjut" diperkuat:** setelah ganti akun dan user bilang "lanjut",
  AI wajib membaca `RINGKASAN_WORKSPACE.txt` + file workspace, melanjutkan kerja,
  lalu meng-update bagian manual ringkasan (Tentang / Status Pekerjaan / File
  Penting) tanpa menghapus penanda `CR-AUTO`.

### Fixed
- Stream "Thinking stuck": `startGuard()` memakai `controller.enqueue()`/`close()`
  dan `syntheticValidSse()`.
- Cloudflare challenge loop saat env proxy shell terwaris ke WebView (dokumentasi
  launch dengan env proxy dibersihkan).

### Docs / Repo
- Repo di-rename menjadi `WALKOER44/cc-r` dan dijadikan **public**.
- README diperbarui: nama `cc-r`, status beta Linux dulu (rencana Linux, Windows,
  macOS), alur workspace-only + `RINGKASAN_WORKSPACE.txt`, selector workspace.
- Ditambahkan `CHANGELOG.md`.

## [0.1.0] — initial (commit `25d00e4`)

### Added
- Pool akun + login magic link + farm batch di worker tersembunyi.
- Switch / rotate manual & otomatis, deteksi limit, WARP IP guard.
- SQLite WAL (`claude_rust.db`): profiles, conversations, messages.
- Prompt pack `<cr-tool>` untuk akses file/shell lokal.
- Hot-swap kredensial tanpa reload + unified history (dihapus di 0.1.1).
- Auto-skip Cloudflare challenge lewat `scripts/first_login.py --mode cf`.
