<div align="center">

<img src="assets/sparkclip.ico" alt="SparkClip" width="76" height="76"/>

# SparkClip

**The native clipboard manager Windows 11 should have shipped with.**

Ultra-fast clipboard history, pinned snippets, offline image OCR & QR recognition, smart text transforms, and multilingual emoji picker — built in pure **Rust + Slint** over **native Win32 + DirectComposition** with **~4–6 MB idle RAM** and **0.00% idle CPU**.

[![Windows 11 x64](https://img.shields.io/badge/Windows%2011-x64%20Native-0078D4?style=flat-square&logo=windows11&logoColor=white)](https://github.com/rostikowb/sparkclip/releases)
[![Idle RAM](https://img.shields.io/badge/Idle%20RAM-4--6%20MB-79DBC2?style=flat-square)](docs/assets/ram-benchmark.svg)
[![Idle CPU](https://img.shields.io/badge/Idle%20CPU-0.00%25-87C6FF?style=flat-square)](#why-sparkclip)
[![License: MIT](https://img.shields.io/badge/License-MIT-BAABFF?style=flat-square)](LICENSE)
[![Listed on Rustyard](https://rustyard.store/badge.svg)](https://rustyard.store/apps/sparkclip/)

[**Download Installer (Win11 x64)**](https://github.com/rostikowb/sparkclip/releases/latest) · [**Portable EXE / ZIP**](https://github.com/rostikowb/sparkclip/releases/latest) · [**30 Languages**](#languages) · [**Keyboard Shortcuts**](#keyboard-shortcuts) · [**Changelog**](CHANGELOG.md)

</div>

---

<p align="center">
  <img src="docs/screenshots/history-dark.png" alt="SparkClip Dark Theme" width="265"/>
  &nbsp;&nbsp;
  <img src="docs/screenshots/history-light.png" alt="SparkClip Light Theme" width="265"/>
  &nbsp;&nbsp;
  <img src="docs/screenshots/emoji-dark.png" alt="SparkClip Multilingual Emoji Picker" width="265"/>
</p>

## Why SparkClip?

Windows 11's built-in input host (`TextInputHost.exe` + `cbdhsvc`, powering `Win + V` & `Win + .`) caps history at **25 unsearchable items wiped on reboot**, yet routinely balloons to **hundreds of MB of RAM** over a work session and hesitates every time you press the shortcut. Most alternatives pull in **Electron**, **WebView2**, or **Qt** — trading one bloated runtime for another.

SparkClip is a **single standalone ~12.5 MB Windows binary** powered by native Win32 hooks, Direct3D 11 + DirectComposition flip-model presentation, persistent SQLite WAL storage (**500 / 1,000 / Unlimited** items surviving reboots), and O(1) virtualized lists — **zero WebView2, zero `wgpu`/OpenGL bloat, zero telemetry**.

<p align="center">
  <img src="docs/assets/ram-benchmark.svg" alt="Idle Private RAM Comparison Chart" width="760"/>
</p>

| Clipboard Manager | Idle Private RAM | History Limit | Engine | Replaces `Win+V` | Offline OCR & QR | Privacy Guard | License |
| :--- | :---: | :---: | :--- | :---: | :---: | :---: | :---: |
| **SparkClip** | **4–6 MB** *(~5.9 MB @ 1,000 items)* | **500 / 1,000 / Unlimited** *(persistent)* | **Rust + Slint + Win32 DirectComposition** | Yes (+ optional Admin UIPI mode) | **Built-in WinRT OCR + QR** | Password + `.exe` + Timed Pause | MIT |
| Windows Input Host (`Win+V` / `.`) | up to 900 MB\* | 25 *(cleared on reboot, no search)* | XAML / WebView | Built-in | No | Basic | Proprietary |
| Ditto | 15–35 MB | Configurable | C++ / MFC | Via config | No | Yes | GPL |
| CopyQ | 40–90 MB | Configurable | C++ / Qt | Via config | Plugin | Partial | GPL |
| EcoPaste | 90–180 MB | Configurable | Tauri + WebView2 | Via config | Cloud/plugin | Yes | Apache-2.0 |

<sub>*Observed warm RAM of Windows Input Host (<code>TextInputHost.exe</code> + <code>cbdhsvc</code>, which also serves other Windows input features) after active clipboard/emoji use. SparkClip cold-tray idle Private RAM is measured via <code>scripts/bench-release.ps1</code> on a 1,000-item / 200-PNG database.</sub>

---

## Highlights Built for Speed

- **Native `Win + V` & `Win + .` / `Win + ;` Replacement** — Choose between `Win + V`, `Alt + V`, `Ctrl + Shift + V`, and ``Ctrl + ` `` with automatic conflict rollback, plus optional `Win + .` / `Win + ;` (or `Alt + .`) emoji picker replacement — cleanly hiding without waking `TextInputHost.exe`, restoring focus with high-resolution waitable timers, and pasting reliably across browsers, terminals, native GPU apps, and non-Latin keyboard layouts (`VK_LCONTROL` + target-layout hardware scan codes) via `Enter` or plain text (`Shift + Enter`), with non-blocking async decoding for large PNG screenshots.
- **Persistent Searchable History (Up to Unlimited)** — Keep **100, 250, 500 (default), 1,000, or Unlimited** clips in local SQLite WAL storage across reboots, with configurable retention (**7d / 30d / 90d / Never**) and instant substring + deep search.
- **Works Over Administrator Windows *(Optional)*** — By default SparkClip runs completely without admin rights. Because Windows UIPI blocks non-elevated hooks over elevated apps (Task Manager, Admin PowerShell, Argus), Settings includes an optional **Work in Administrator windows** toggle that registers a battery-safe Scheduled Task (`HighestAvailable`) after a single UAC prompt.
- **Hardware VBlank-Paced DirectComposition UI** — `DXGI_SWAP_EFFECT_FLIP_DISCARD` + `FrameLatencyWaitableObject` synced to your display refresh rate, lazy D3D11 init (zero GPU allocation until first open), automatic `IDXGIDevice3::Trim()` on hide, and O(1) list virtualization (~19 mounted rows even at 1,000+ items).
- **Multilingual Offline Windows 11 OCR (`Extract text`) & Offline QR Recognition** — Press `Space` on any copied screenshot to extract text offline using Windows' native `Windows.Media.Ocr` engine with **zero bundled ML weights** (using your installed Windows OCR language packs, with automatic language prioritization and manual language re-run right inside the Editor). Quick preview also silently detects **QR codes** offline in the background — showing a zero-clutter contextual bar ONLY when a QR code is found (safe `http://`/`https://` link open & copy, parsed Wi-Fi SSID & password copy, redacted `otpauth://` 2FA & plain text copy/paste, with privacy boundaries and non-sensitive OCR fallback). Save any clip as PNG via `Ctrl + S`.
- **Smart Auto-Classification, Live Swatches & Structured Search** — Automatically separates plain text, code (`Rust`, `TypeScript`, `Python`, `PowerShell`, `CSS`, `SQL`, `JSON`, `HTML`), URLs (domain + muted path), colors (`#HEX`, `rgb()`, `hsl()` with circular color swatch), screenshots (async PNG thumbnails), and Explorer files (`CF_HDROP`). Filter history with `app:`, `type:`, `is:pinned`, and `is:json` *(up to 512 KiB)* right in the search bar.
- **Named Pinned Snippets (`F2`)** — Pin frequently used text, code, URLs, colors, screenshots, or files and give them memorable custom names up to 64 characters. Custom names are searchable alongside content while pinned and never alter the pasted content.
- **Text Transforms & Working-Copy Chaining** — Trim whitespace, deduplicate/remove empty/join/sort lines *(lightweight Unicode sort)*, convert case (`UPPER`, `lower`, `camelCase`, `PascalCase`, `snake_case`, `kebab-case`), URL encode/decode, or lossless `JSON Pretty` / `JSON Minify` — chain transforms in the inline Editor with one-click Reset or run quick actions from the context menu.
- **Multilingual Emoji & Symbol Search** — Search in [30 languages](#languages) at once, regardless of your interface language. The picker displays country flags as SVGs instead of Windows letter pairs and pastes them as standard Unicode.
- **Password & Privacy Guard + Timed Pause** — Automatically ignores `ExcludeClipboardContentFromMonitorProcessing`, `CanIncludeInClipboardHistory`, `Clipboard Viewer Ignore` (`KeePassXC`, `1Password`, `Bitwarden`, etc.), custom excluded `.exe` apps, plus timed Pause Recording (**5m / 15m / 30m / 1h / Until I resume**) that persists across restarts.
- **Move to Top After Use** — Choose which clips move to the top when you paste or copy them: **Off**, **Unpinned**, or **All**. Choose **Off** to keep your `1–9` quick-paste order stable. Pinned clips also have their own **Pinned** tab.
- **Silent, Honest Auto-Updates** — Checks GitHub Releases once every 24h with **no intrusive popups**: just a subtle dot on `⚙`, an in-app **What's New** changelog, **Skip this version**, and **SHA-256 verification** before updating.

---

## Quick Install

### Option 1: Windows Installer *(Recommended)*
Download either installer from [**GitHub Releases**](https://github.com/rostikowb/sparkclip/releases/latest):
- **`SparkClip-vX.Y.Z-x64.msi`** — Native WiX Windows Installer (per-user, no admin required) with clean checkboxes for **Start with Windows**, **Disable built-in Windows Win+V**, and shortcuts *(also used by Rustyard)*.
- **`SparkClip-Setup-vX.Y.Z.exe`** — Multilingual Inno Setup installer (16 installer languages; auto-detects Windows locale for all 30 app languages), including an optional **Work in Administrator windows** checkbox.

### Option 2: Portable Single-EXE / ZIP
Download `sparkclip.exe` from [**GitHub Releases**](https://github.com/rostikowb/sparkclip/releases/latest) and run it anywhere. Pass `--minimized` to launch straight into the system tray.

> **Windows SmartScreen & Supply-Chain Trust:** Because SparkClip is a free, independent open-source project without a paid code-signing certificate, Windows SmartScreen may show *"Windows protected your PC"* on first run — click **More info → Run anyway** to proceed. Every binary and installer is compiled directly from this repository's public source code on GitHub-hosted `windows-latest` runners (never uploaded from a local machine) and ships with `SHA256SUMS.txt` plus cryptographic **GitHub Build Provenance Attestations (SLSA)** — or you can [build from source](#build-from-source) yourself.

---

## Languages

SparkClip includes **30 languages** for the interface and system tray. On first launch, it uses your Windows display language if available, otherwise English. Change it anytime in **Settings → Language**.

<table>
  <tr>
    <td><img src="assets/flags/us.svg" width="20" alt=""/>&nbsp;English</td>
    <td><img src="assets/flags/ua.svg" width="20" alt=""/>&nbsp;Українська</td>
    <td><img src="https://raw.githubusercontent.com/lipis/flag-icons/v7.9.0/flags/4x3/by.svg" width="20" alt=""/>&nbsp;Беларуская</td>
    <td><img src="assets/flags/pl.svg" width="20" alt=""/>&nbsp;Polski</td>
    <td><img src="assets/flags/cz.svg" width="20" alt=""/>&nbsp;Čeština</td>
  </tr>
  <tr>
    <td><img src="assets/flags/de.svg" width="20" alt=""/>&nbsp;Deutsch</td>
    <td><img src="https://raw.githubusercontent.com/lipis/flag-icons/v7.9.0/flags/4x3/nl.svg" width="20" alt=""/>&nbsp;Nederlands</td>
    <td><img src="assets/flags/fr.svg" width="20" alt=""/>&nbsp;Français</td>
    <td><img src="assets/flags/es.svg" width="20" alt=""/>&nbsp;Español</td>
    <td><img src="assets/flags/pt.svg" width="20" alt=""/>&nbsp;Português</td>
  </tr>
  <tr>
    <td><img src="assets/flags/it.svg" width="20" alt=""/>&nbsp;Italiano</td>
    <td><img src="https://raw.githubusercontent.com/lipis/flag-icons/v7.9.0/flags/4x3/ro.svg" width="20" alt=""/>&nbsp;Română</td>
    <td><img src="assets/flags/lt.svg" width="20" alt=""/>&nbsp;Lietuvių</td>
    <td><img src="https://raw.githubusercontent.com/lipis/flag-icons/v7.9.0/flags/4x3/lv.svg" width="20" alt=""/>&nbsp;Latviešu</td>
    <td><img src="https://raw.githubusercontent.com/lipis/flag-icons/v7.9.0/flags/4x3/ee.svg" width="20" alt=""/>&nbsp;Eesti</td>
  </tr>
  <tr>
    <td><img src="assets/flags/fi.svg" width="20" alt=""/>&nbsp;Suomi</td>
    <td><img src="https://raw.githubusercontent.com/lipis/flag-icons/v7.9.0/flags/4x3/no.svg" width="20" alt=""/>&nbsp;Norsk (bokmål)</td>
    <td><img src="https://raw.githubusercontent.com/lipis/flag-icons/v7.9.0/flags/4x3/se.svg" width="20" alt=""/>&nbsp;Svenska</td>
    <td><img src="https://raw.githubusercontent.com/lipis/flag-icons/v7.9.0/flags/4x3/dk.svg" width="20" alt=""/>&nbsp;Dansk</td>
    <td><img src="https://raw.githubusercontent.com/lipis/flag-icons/v7.9.0/flags/4x3/tr.svg" width="20" alt=""/>&nbsp;Türkçe</td>
  </tr>
  <tr>
    <td><img src="https://raw.githubusercontent.com/lipis/flag-icons/v7.9.0/flags/4x3/az.svg" width="20" alt=""/>&nbsp;Azərbaycanca</td>
    <td><img src="https://raw.githubusercontent.com/lipis/flag-icons/v7.9.0/flags/4x3/ge.svg" width="20" alt=""/>&nbsp;ქართული</td>
    <td><img src="https://raw.githubusercontent.com/lipis/flag-icons/v7.9.0/flags/4x3/am.svg" width="20" alt=""/>&nbsp;Հայերեն</td>
    <td><img src="https://raw.githubusercontent.com/lipis/flag-icons/v7.9.0/flags/4x3/kz.svg" width="20" alt=""/>&nbsp;Қазақша</td>
    <td><img src="https://raw.githubusercontent.com/lipis/flag-icons/v7.9.0/flags/4x3/cn.svg" width="20" alt=""/>&nbsp;简体中文</td>
  </tr>
  <tr>
    <td><img src="https://raw.githubusercontent.com/lipis/flag-icons/v7.9.0/flags/4x3/tw.svg" width="20" alt=""/>&nbsp;繁體中文</td>
    <td><img src="assets/flags/jp.svg" width="20" alt=""/>&nbsp;日本語</td>
    <td><img src="https://raw.githubusercontent.com/lipis/flag-icons/v7.9.0/flags/4x3/kr.svg" width="20" alt=""/>&nbsp;한국어</td>
    <td><img src="https://raw.githubusercontent.com/lipis/flag-icons/v7.9.0/flags/4x3/vn.svg" width="20" alt=""/>&nbsp;Tiếng Việt</td>
    <td><img src="https://raw.githubusercontent.com/lipis/flag-icons/v7.9.0/flags/4x3/id.svg" width="20" alt=""/>&nbsp;Bahasa Indonesia</td>
  </tr>
</table>

**Try it:** Press `Win + .` and search for `cat`, `кіт`, `kissa`, or `猫`. All four find the same emoji without switching languages.

Missing your language or spotted a typo? [Add or improve a translation](#contribute-a-translation).

---

## Keyboard Shortcuts

| Shortcut | Action |
| :--- | :--- |
| `Win + V` / `Alt + V` / `Ctrl + Shift + V` / `` Ctrl + ` `` | Open or close **SparkClip** (customizable) |
| `Win + .` / `Win + ;` *(or `Alt + .`)* | Open directly to **Emoji** picker (toggleable in Settings) |
| `↑` / `↓` / `1–9` / `Alt + 1–9` | Navigate or quick-paste clip `1–9` |
| `Enter` / `Shift + Enter` | Paste item / Paste as plain text |
| `Space` | Open inline **Quick Preview** (zoom images, OCR, QR codes, edit text) |
| `Ctrl + S` *(in image preview)* | Save image as `.png` |
| `Ctrl + P` | Pin or unpin selected item |
| `F2` | Rename selected **pinned** item (custom snippet title) |
| `Ctrl + C` | Copy selected item without closing |
| `Del` | Delete item (with **5-second Undo**) |
| `Tab` / `Shift + Tab` | Switch between **Clipboard / Pinned / Emoji / Symbols** |
| `F4` / `F10` / `Ctrl + ,` / `F1` | Type filter / Actions menu / Settings / Shortcuts |
| `Esc` | Clear search / Close preview / Hide popup |

---

## Contribute a translation

To improve a translation, edit its file in [`locales/`](locales/). To add a language, copy [`locales/en.toml`](locales/en.toml) to `locales/<language-tag>.toml` (for example, `is.toml` or `fr-CA.toml`). Set `name` to the language's **native name** and translate the values, not the keys. The next build includes the language in **Settings → Language** and in Windows language detection. No Rust or Slint edits, registration list, or extra files next to the EXE are needed.

- If Windows font fallback misses characters, set `font` next to `name` to a Windows font family (see `zh.toml`). This also applies to the native name in the language picker.
- Keep placeholders such as `{count}`, `{file}`, and `{error}`. You can reorder them.
- In `[counts]`, include `other` and the forms your language needs (`zero`, `one`, `two`, `few`, `many`). SparkClip selects the Unicode CLDR cardinal form for each number. Use only `other` when all forms are identical.
- Translate `[groups]` and `[glyphs]` for the picker. `[aliases]` is optional: add space-separated search terms under a glyph key or `screenshot`. Search covers all bundled languages at once.
- Run `cargo test --locked --test locales` before submitting. Missing entries use English while you work, but CI lists gaps and rejects incomplete catalogs.

Windows language detection tries the full language tag first, then less specific tags. The separate Inno Setup wizard uses its own `.isl` files.

---

## Build from Source

Requires **Rust 1.95+** on Windows 11 (x64):

```powershell
git clone https://github.com/rostikowb/sparkclip.git
cd sparkclip
cargo test
cargo build --release
```

The standalone executable (importing Windows system DLLs only) is built at `target/release/sparkclip.exe`.

---

## Credits & License

- Built with [**Slint**](https://slint.dev/) UI toolkit ([Slint Royalty-free License 2.0](https://slint.dev/legal/royalty-free)).
- Country flag SVGs from [**flag-icons**](https://github.com/lipis/flag-icons) (MIT) — see [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md) for all bundled third-party licenses.
- **SparkClip** source code is licensed under the [**MIT License**](./LICENSE).

<p>
  <a href="https://slint.dev/">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-dark.svg">
      <source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-light.svg">
      <img alt="Made with Slint" src="https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-light.svg" height="44">
    </picture>
  </a>
</p>
