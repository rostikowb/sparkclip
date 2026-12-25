# Changelog

All notable changes to **SparkClip** are documented in this file.

## [0.2.0] - 2026-12-26

### Highlights
- **30 languages, up from 2.** SparkClip detects your Windows display language on first launch. You can change it in **Settings → Language**. Upgrading keeps your existing choice.
- **Named Pinned Snippets (`F2`).** Give any pinned clip (text, code, URL, color, screenshot, or file) a custom name up to 64 characters via context menu → **Rename** or `F2`. Custom names display above the content preview while pinned, work with search and structured filters, survive re-copying, Undo, and Move to top after use, and stay saved if you unpin and later re-pin. `Enter` always pastes the original clipboard content.
- **Structured Search Filters.** Narrow clipboard history right from the search box with `app:` (e.g. `app:"Visual Studio Code"`), `type:` (`text`, `image`, `code`, `url`, `color`, `file`), `is:pinned`, and `is:json`, combined with free text or SQLite Deep Search. Normal colons (`https://...`, `14:35`, `std::vec`) and quoted literals (`"is:pinned"`) stay plain text. *Note: `is:json` matches valid JSON clips up to 512 KiB.*
- **Expanded Text Transforms & Editor Chaining.** Added **Remove duplicate lines**, **Remove empty lines**, **Sort lines A–Z / Z–A**, **Join lines**, `camelCase`, `PascalCase`, `snake_case`, `kebab-case`, **URL Encode / Decode**, and **JSON Minify**, alongside `Trim`, `UPPERCASE`, `lowercase`, and lossless **JSON Pretty**. Chain multiple transforms sequentially in the **Working-Copy Editor** with one-click **Reset**; large transforms run off the UI thread. *Note: line sorting uses a lightweight Unicode case-folded sort rather than full locale-specific collation.*
- **Multilingual Windows OCR & Editor Re-Run.** Automatic OCR now prioritizes your SparkClip UI language, Windows display language, and English across installed Windows OCR packs with cross-script scoring. You can also choose any installed OCR language pack in the Editor and click **Recognize again** (with overwrite confirmation when you have edits). *Note: offline OCR uses Windows' built-in `Windows.Media.Ocr` engine and depends on the OS language packs installed on your system.*
- **Offline QR Code Recognition in Quick Preview.** Opening a screenshot in **Quick preview** (`Space`) silently scans for QR codes in the background (zero scanning on capture, 0% idle CPU/RAM, 100% offline). When no QR code is present, the UI stays unchanged; when found, a compact contextual bar appears with smart actions: **Open** + **Copy** for safe `http://` / `https://` links (non-web schemes are never auto-launched), parsed SSID + **Copy password** (or **Copy** for open networks) for Wi-Fi QR codes, and **Copy** / **Paste** for plain text and redacted `otpauth://` 2FA codes. Decoded QR payloads are never auto-inserted into `history.db`, secrets mark Windows privacy clipboard formats (including `CanUploadToCloudClipboard`) and capture boundaries, and **Extract text** (OCR) falls back cleanly to non-sensitive decoded QR content when Windows OCR finds no text (secrets such as Wi-Fi passwords and `otpauth://` stay restricted to Quick Preview's privacy-marked actions).
- **Timed Pause Recording.** Pause clipboard capture for **5m**, **15m**, **30m**, **1h**, or **Until I resume** from the More menu (`F10`) or system tray. Shows the local resume time (`HH:MM`), persists across restarts, and resumes automatically when the timer expires.
- **Shortcut Dropdown & Safe Conflict Recovery.** Choose between `Win+V`, `Alt+V`, `Ctrl+Shift+V`, and `Ctrl + Backtick` in **Settings → Shortcut**. Hotkey switches run asynchronously with automatic rollback and an actionable warning if another app already uses the shortcut.
- **Move to top after use.** Choose which clips move to the top when you paste or copy them: **Off**, **Unpinned**, or **All**. New installs default to **Unpinned**. Upgrades default to **Off** to preserve your `1–9` quick-paste order.

### Languages, Search & Storage
- Search for emoji and symbols in all 30 languages at once. For example, `cat`, `кіт`, `kissa`, and `猫` all find the same emoji.
- Polish emoji search accepts both `miłość` and `milosc`. Turkish and Azerbaijani searches match dotted and dotless I in both the picker and clipboard history (including custom snippet titles). Older clips remain searchable while SparkClip rebuilds the search index in the background.
- Incremental SQLite schema migration to `v4` upgrades existing `v0.1.x` / `v0.1.4` databases cleanly without re-running completed migrations.
- The tray menu, notifications, and PNG file type labels follow the app language. Counts use each language's plural rules.
- The Inno Setup installer now supports 16 languages, with separate options for Brazilian and European Portuguese.
- Contributors can add a language with one file in `locales/`. Automated checks flag missing translations and placeholders.

### Reliability
- **Auto-Paste Across Native GPU Apps & Non-Latin Layouts:** `SendInput` paste synthesis now sends `VK_LCONTROL` with target-layout hardware scan codes resolved via `MapVirtualKeyExW` and a brief modifier hold, ensuring reliable `Ctrl+V` pasting into custom Win32/GPU frameworks and non-Latin keyboard layouts.

### Safety & Release Checks
- **Safe Mode:** With existing clipboard history, SparkClip now checks that a minimal settings file matches what the installer writes before allowing recording or automatic cleanup.
- **VirusTotal:** When enabled, the release workflow checks the portable EXE and both installers before publication. It blocks the release if any file exceeds its detection threshold or triggers a Microsoft Defender detection, and reports all flagged vendors in the workflow summary.

Thanks to @qiushui95 for Simplified Chinese, Windows language detection, and the new shortcut (#2), as well as the history ordering option (#3, #4).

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
