# Changelog

All notable changes to **SparkClip** are documented in this file.

## [0.2.0] - 2026-12-24

### Highlights
Major **multilingual & usability release**: **30 bundled languages** with CLDR plural rules and automatic Windows locale detection, **Move to top after use** history ordering, **`` Ctrl+` ``** shortcut preset with conflict alerts, and a single-file `locales/*.toml` translation architecture — still **~6 MB idle RAM** and **0% idle CPU**.

### Localization & Internationalization
- **30 Bundled Languages:** Expanded SparkClip from 2 to **30 languages** — English (`en`), Українська (`uk`), Беларуская (`be`), Polski (`pl`), Čeština (`cs`), Deutsch (`de`), Nederlands (`nl`), Français (`fr`), Español (`es`), Português (`pt`), Italiano (`it`), Română (`ro`), Lietuvių (`lt`), Latviešu (`lv`), Eesti (`et`), Suomi (`fi`), Norsk (`nb`), Svenska (`sv`), Dansk (`da`), Türkçe (`tr`), Azərbaycanca (`az`), ქართული (`ka`), Հայերեն (`hy`), Қазақша (`kk`), 简体中文 (`zh`), 繁體中文 (`zh-Hant`), 日本語 (`ja`), 한국어 (`ko`), Tiếng Việt (`vi`), and Bahasa Indonesia (`id`) — with a scrollable language picker, native Windows fonts, CLDR plural rules, multilingual emoji/symbol search across all 30 languages, and 16-language Inno Setup wizard support.
- **Automatic First-Launch Locale Detection:** Automatically selects the user's Windows UI language on fresh install (including `zh-TW`/`zh-HK`/`zh-MO` → `zh-Hant` and `nn`/`no` → `nb`) without ever overriding existing settings.
- **Single-File Community Translations:** Compiled `locales/*.toml` catalogs with English fallback and automated CI completeness validation — contributors can add a new language with a single TOML file.
- **Turkish & Azerbaijani Search Folding:** Properly folds dotted/dotless I (`İ`/`ı` → `i`) across both the emoji catalog and SQLite deep search, with automatic background re-indexing on upgrade from `v0.1.4`.

### Features & Fixes
- **Move Item to Top After Use (#3, #4 — thanks @qiushui95):** Added a 3-state **Move to top after use** setting (`Off` / `Unpinned` / `All`) covering paste and copy actions; defaults to `Unpinned` on fresh installs and `Off` on existing configs so muscle-memory `1–9` shortcuts stay intact.
- **`` Ctrl+` `` Hotkey Preset & Conflict Notice (#2 — thanks @qiushui95):** Added `` Ctrl+` `` to the global shortcut cycle and show a localized notification if Windows reports a shortcut conflict.
- **Installer Bootstrap Hardening:** Fixed a case where a damaged installer configuration could enable clipboard capture and history cleanup instead of entering Safe Mode, and synced the canonical bootstrap allowlist with all 16 Inno Setup languages.

## [0.1.4] - 2026-12-23

### Highlights
Major **stability, privacy, and data-integrity hardening** release, plus **native Windows emoji picker replacement (`Win+.` / `Win+;`)**, fail-closed Safe Mode for corrupted/missing configs, race-free PNG & Undo lifecycle management, instant privacy-rule enforcement, atomic settings persistence, background Unicode search migration, and verified third-party notices.

### Features
- **Native Windows Emoji Picker Replacement:** SparkClip now supports `Win+.` and `Win+;` shortcuts (enabled by default, opening directly to the Emoji tab), with an option in **Settings → General** to restore the built-in Windows emoji panel at any time.

### Privacy & Safe Mode Hardening
- **Fail-Closed Safe Mode:** Detects corrupted, empty, truncated, or unexpectedly missing `config.toml` (when `history.db` already exists), creates a `.corrupt` backup, pauses clipboard capture, uses truly non-destructive unlimited defaults (`history_limit = 0`, `retention_days = 0`), and keeps Safe Mode active across restarts until explicitly confirmed from the always-visible warning banner.
- **Separated Safe Mode Confirmation & Explicit Pause State:** Normal Resume actions (More menu `F10`, tray menu) can never silently confirm Safe Mode across any tab; tray and UI pass explicit `Pause` / `Resume` states instead of blind toggles so concurrent clicks never accidentally resume recording.
- **Immediate Privacy Rule Invalidation:** Adding an excluded app or changing password filtering bumps a monotonic privacy generation checked inside the database lock before every text, file, and image insert, cancelling any in-flight capture from before the change.
- **Protected Safe Mode Marker:** Serializes `needs_privacy_confirmation` at the top of `config.toml` and validates top, privacy, and tail schema keys so truncated files can never silently clear Safe Mode.

### Data Integrity, Clipboard & UI Reliability
- **Race-Free PNG & Undo Lifecycle:** Centralized `ImageLifecycle` ownership synchronized with the SQLite lock across background image encoding, `prune()`, `clear_unpinned()`, 5-second Undo, and fail-closed startup orphan cleanup (`img_*.png` only).
- **Resilient Undo & Re-Copy Merge:** Failed Undo attempts preserve `pending_undo` and PNG protection so the user can retry without losing items, and restoring an item whose content was re-copied during the Undo window merges cleanly (`ON CONFLICT(content_hash) DO UPDATE`) preserving pinned state and fresher timestamps.
- **Generation-Bound Paste Feedback:** Async PNG decode/copy errors and `paste_into_window()` fallbacks (e.g. UIPI / focus loss) are bound to paste generation so stale notices never appear after a newer copy/paste, and hidden-popup failures surface non-intrusively via tray notifications.
- **Two-Phase Settings & Windows Registry Persistence:** Persists `config.toml` atomically before mutating Windows autostart or clipboard-history registry keys, rolling back cleanly if a registry update fails.
- **Strict 64-Bit Context Menu IDs & Draft Retention Limits:** Context-menu actions bind strictly to full 64-bit SQLite clip IDs; cycling history limit (now including `Unlimited`) or retention days stays in draft until leaving Settings.
- **Zero-Stall Unicode Search Migration:** Legacy databases upgrade `search_norm` incrementally in the background while read-only deep search works immediately for Cyrillic and apostrophe-normalized queries.

### Installers, Packaging & Compliance
- **Installer Upgrade & Uninstall Polish:** Preserves user-chosen WiX MSI installation options across upgrades (including from `v0.1.3`) and preserves custom install directories starting from `v0.1.4+` upgrades, adds 3-state Inno Setup registry restoration on uninstall, and verifies both Inno Setup and WiX MSI builds in CI.
- **Verified Third-Party Notices:** Fixed `scripts/update-notices.ps1` to extract verbatim upstream copyright and license notices (never substituting Cargo `authors`) and fail loudly on missing notices, regenerating `THIRD_PARTY_NOTICES.md`.

---

## [0.1.3] - 2026-12-19

### Highlights
Adds a **native WiX v5 Windows Installer (`.msi`)** with clean installation option checkboxes (eliminating Inno Setup heuristic false positives: **1/61** on VirusTotal vs 5/68), a **3-mode SHA-256 verified auto-updater**, and a **smart one-time Administrator Mode tip**.

### Installers & Auto-Updater
- **Native WiX v5 `.msi` Installer (`SparkClip-v0.1.3-x64.msi`):** Per-user Windows Installer shipped alongside the bilingual EN/UK Inno Setup `.exe` and portable `.zip`/`.exe`. Features branded artwork and a clean **Installation Options** checkbox dialog (Start with Windows, Disable built-in Windows `Win+V`, Start Menu shortcut, optional Desktop shortcut) plus automatic upgrade and clean uninstall.
- **3-Mode SHA-256 Verified Auto-Updater:** Automatically detects whether SparkClip was installed via **MSI** (`msiexec /passive`), **Inno Setup** (`/SILENT`), or **Portable** (`--apply-update`), verifies `SHA256SUMS.txt`, and relaunches seamlessly.

### Usability & Fixes
- **Contextual One-Time Administrator Mode Tip:** When running non-elevated and invoked from an elevated window (Task Manager, Admin PowerShell/Terminal, Argus), SparkClip shows a subtle dismissible one-time banner linking directly to **Settings** so users immediately know how to enable `Win+V` over Admin apps.
- **Windows PE Metadata Fix:** Replaced the UTF-8 em-dash in `FileDescription` with a plain ASCII hyphen to prevent `â€”` mojibake in Windows file properties.

---

## [0.1.2] - 2026-12-18

### Highlights
This release replaces `winit` + GDI `softbuffer` with a **100% native Win32 + Direct3D 11 + DirectComposition** window backend, adds **O(1) list virtualization**, slashes paste latency across text and screenshots, and introduces an optional **Administrator windows** mode.

### Performance & Rendering
- **Native Win32 + Direct3D 11 + DirectComposition Backend:** Replaced `winit` and `softbuffer` with hardware flip-model presentation (`DXGI_SWAP_EFFECT_FLIP_DISCARD`, `WS_EX_NOREDIRECTIONBITMAP`, `IDCompositionVisual`), hardware `FrameLatencyWaitableObject` VBlank pacing (**59.2 FPS** locked to 60 Hz with `0.42 ms` DComp commit), lazy D3D11 initialization (**~4–6 MB** idle tray RAM with 0 GPU allocations while hidden), and automatic `IDXGIDevice3::Trim()` + pixel buffer release on hide.
- **Faster Software Rasterization:** Enabled `opt-level = 3` for Slint's rasterizer and added branchless, division-free `blend_slice` BGRA compositing.
- **True O(1) List Virtualization & Lightweight SQLite Summaries:** Mounts only ~19 visible rows regardless of history size (tested at 1,000+ items and 200 PNGs), stores `is_json` at insert time, queries 512-char summaries instead of full blobs, performs deep search across large pastes without loading multi-MB payloads into RAM, and manages thumbnails with a bounded LRU cache.
- **Instant Paste Pipeline:** Replaced Windows' ~15.6 ms quantum `thread::sleep` with high-resolution waitable timers (`CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`) for focus restoration, deferred GPU trim by 80 ms after hiding so `Ctrl+V` fires immediately, moved PNG screenshot RGBA→DIB encoding off the UI thread (`opt-level = 3` for `png`/`fdeflate`), and tightened `OpenClipboard` retries to 4 ms.

### Features
- **Optional Administrator Windows Mode (UIPI Support):** Added an opt-in **Work in Administrator windows** toggle in **Settings → General** and an unchecked checkbox in the Inno Setup installer. When enabled, SparkClip registers a battery-safe Windows Scheduled Task (`HighestAvailable`) after a single UAC prompt so `Win + V` works inside elevated apps (Task Manager, Admin PowerShell/Terminal, Argus). Automatically cleaned up on disable or uninstall.
- **Permanent 1,000-Item CI & Release Benchmark Gate:** Added `scripts/bench-release.ps1` and `stress_1000_items_regression` to enforce binary size, idle RAM, idle CPU, DB load latency, deep search speed, and row-virtualization budgets on every commit and release.

### Bug Fixes
- Fixed 3-line text previews clipping the top of line 1 and bottom of line 3 inside `ClipRow`.
- Fixed initial `FrameLatencyWaitableObject` semaphore consumption and subpixel animation tail wake-ups.
- Made offline Cyrillic Windows OCR unit test skip gracefully on headless CI runners without Cyrillic language packs installed.

---

## [0.1.1] - 2026-12-18

- Added **60 FPS inertial `SmoothScroll`** with thin Fluent 2 overlay scrollbar and improved multi-line card geometry.
- Added **Disable built-in Windows Win+V** option in Settings & installer (frees ~150–900 MB of `TextInputHost.exe` RAM).
- Fixed dark-mode Cyrillic OCR garbling via automatic inverted-theme bitmap preprocessing (`Windows.Media.Ocr`).
- Configured automated **GitHub Build Provenance Attestations (SLSA)** and `SHA256SUMS.txt` on every release.

---

## [0.1.0] - 2026-12-17

- Initial open-source release of **SparkClip**: native Windows 11 clipboard history, pinned snippets, offline WinRT OCR, 1-click text transforms (`UPPER`, `lower`, `Trim`, `JSON Pretty`), bilingual (EN/UK) emoji & symbols picker with crisp SVG flags, password/privacy guards, Fluent Mica/Acrylic theming, Inno Setup installer, and SHA-256 verified auto-updater.
