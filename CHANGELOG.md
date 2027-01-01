# Changelog

Semua perubahan penting dicatat di file ini. Format mengikuti
[Keep a Changelog](https://keepachangelog.com/) dan penomoran versi SemVer.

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
