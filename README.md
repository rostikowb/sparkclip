<div align="center">

<img src="assets/sparkclip.ico" alt="SparkClip" width="76" height="76"/>

# SparkClip

**The native clipboard manager Windows 11 should have shipped with.**

Ultra-fast clipboard history, pinned snippets, offline image OCR, smart text transforms, and multilingual emoji picker — built in pure **Rust + Slint** over **native Win32 + DirectComposition** with **~4–6 MB idle RAM** and **0.00% idle CPU**.

[![Windows 11 x64](https://img.shields.io/badge/Windows%2011-x64%20Native-0078D4?style=flat-square&logo=windows11&logoColor=white)](https://github.com/rostikowb/sparkclip/releases)
[![Idle RAM](https://img.shields.io/badge/Idle%20RAM-4--6%20MB-79DBC2?style=flat-square)](docs/assets/ram-benchmark.svg)
[![Idle CPU](https://img.shields.io/badge/Idle%20CPU-0.00%25-87C6FF?style=flat-square)](#why-sparkclip)
[![License: MIT](https://img.shields.io/badge/License-MIT-BAABFF?style=flat-square)](LICENSE)
[![Listed on Rustyard](https://rustyard.store/badge.svg)](https://rustyard.store/apps/sparkclip/)

[**Download Installer (Win11 x64)**](https://github.com/rostikowb/sparkclip/releases/latest) · [**Portable EXE / ZIP**](https://github.com/rostikowb/sparkclip/releases/latest) · [**Changelog**](CHANGELOG.md) · [**Keyboard Shortcuts**](#keyboard-shortcuts)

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

Windows 11's built-in input host (`TextInputHost.exe` + `cbdhsvc`, powering `Win + V` & `Win + .`) routinely balloons to **hundreds of MB of RAM** over a work session and hesitates every time you press the shortcut. Most alternatives pull in **Electron**, **WebView2**, or **Qt** — trading one bloated runtime for another.

SparkClip is a **single standalone ~11 MB Windows binary** powered by native Win32 hooks, Direct3D 11 + DirectComposition flip-model presentation, SQLite WAL, and O(1) virtualized lists — **zero WebView2, zero `wgpu`/OpenGL bloat, zero telemetry**.

<p align="center">
  <img src="docs/assets/ram-benchmark.svg" alt="Idle Private RAM Comparison Chart" width="760"/>
</p>

| Clipboard Manager | Idle Private RAM | Engine | Replaces `Win+V` | Offline Image OCR | Privacy Guard | License |
| :--- | :---: | :--- | :---: | :---: | :---: | :---: |
| **SparkClip** | **4–6 MB** *(5.8 MB @ 1,000 items)* | **Rust + Slint + Win32 DirectComposition** | Yes (+ optional Admin UIPI mode) | **Built-in WinRT OCR** | Password + `.exe` filter | MIT |
| Windows Input Host (`Win+V` / `.`) | up to 900 MB\* | XAML / WebView | Built-in | No | Basic | Proprietary |
| Ditto | 15–35 MB | C++ / MFC | Via config | No | Yes | GPL |
| CopyQ | 40–90 MB | C++ / Qt | Via config | Plugin | Partial | GPL |
| EcoPaste | 90–180 MB | Tauri + WebView2 | Via config | Cloud/plugin | Yes | Apache-2.0 |

<sub>*Observed warm RAM of Windows Input Host (<code>TextInputHost.exe</code> + <code>cbdhsvc</code>, which also serves other Windows input features) after active clipboard/emoji use. SparkClip cold-tray idle Private RAM is measured via <code>scripts/bench-release.ps1</code> on a 1,000-item / 200-PNG database.</sub>

---

## Highlights Built for Speed

- **Native `Win + V` & `Win + .` / `Win + ;` Replacement** — Low-level hook intercepts `Win + V` (clipboard) and optionally `Win + .` / `Win + ;` (emoji, plus `Alt + .`) cleanly without popping the Start Menu or waking `TextInputHost.exe`, hides instantaneously, restores focus with high-resolution waitable timers, and pastes via `SendInput` (`Enter`) or plain text (`Shift + Enter`) — with non-blocking async decoding for large PNG screenshots.
- **Works Over Administrator Windows *(Optional)*** — By default SparkClip runs completely without admin rights. Because Windows UIPI blocks non-elevated hooks over elevated apps (Task Manager, Admin PowerShell, Argus), Settings includes an optional **Work in Administrator windows** toggle that registers a battery-safe Scheduled Task (`HighestAvailable`) after a single UAC prompt.
- **Hardware VBlank-Paced DirectComposition UI** — `DXGI_SWAP_EFFECT_FLIP_DISCARD` + `FrameLatencyWaitableObject` synced to your display refresh rate, lazy D3D11 init (zero GPU allocation until first open), automatic `IDXGIDevice3::Trim()` on hide, and O(1) list virtualization (~19 mounted rows even at 1,000+ items).
- **Offline Windows 11 OCR (`Extract text`)** — Press `Space` on any copied screenshot to extract Ukrainian/English text offline using Windows' native `Media.Ocr` engine with **zero bundled ML weights**, then edit or paste immediately. Save any clip as PNG via `Ctrl + S`.
- **Smart Auto-Classification & Live Swatches** — Automatically separates plain text, code (`Rust`, `TypeScript`, `Python`, `PowerShell`, `CSS`, `SQL`, `JSON`, `HTML`), URLs (domain + muted path), colors (`#HEX`, `rgb()`, `hsl()` with circular color swatch), screenshots (async PNG thumbnails), and Explorer files (`CF_HDROP`).
- **1-Click Text Transforms** — Trim/clean whitespace, `UPPERCASE`, `lowercase`, `JSON Pretty-Print`, or open URLs directly from the right-click context menu or Quick Preview.
- **Multilingual UI & Emoji Search (30 Languages) with Crisp SVG Flags** — Full interface, system tray, and emoji/symbol search across **30 languages**: English, Українська, Беларуская, Polski, Čeština, Deutsch, Nederlands, Français, Español, Português, Italiano, Română, Lietuvių, Latviešu, Eesti, Suomi, Norsk, Svenska, Dansk, Türkçe, Azərbaycanca, ქართული, Հայերեն, Қазақша, 简体中文, 繁體中文, 日本語, 한국어, Tiếng Việt, and Bahasa Indonesia (with automatic first-launch Windows locale detection). Country flags render as crisp vector SVGs instead of Windows letter pairs while pasting standard Unicode sequences.
- **Password & Privacy Guard** — Automatically ignores `ExcludeClipboardContentFromMonitorProcessing`, `CanIncludeInClipboardHistory`, `Clipboard Viewer Ignore` (`KeePassXC`, `1Password`, `Bitwarden`, etc.), custom excluded `.exe` apps, plus one-click Pause Recording.
- **Pin Without Shuffling `1–9`** — Pinned clips stay in chronological order inside **Clipboard** so your muscle-memory `1–9` quick-paste numbers never jump around, and get their own dedicated **Pinned** tab.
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

## Keyboard Shortcuts

| Shortcut | Action |
| :--- | :--- |
| `Win + V` / `Alt + V` / `Ctrl + Shift + V` / `` Ctrl + ` `` | Open or close **SparkClip** (customizable) |
| `Win + .` / `Win + ;` *(or `Alt + .`)* | Open directly to **Emoji** picker (toggleable in Settings) |
| `↑` / `↓` / `1–9` / `Alt + 1–9` | Navigate or quick-paste clip `1–9` |
| `Enter` / `Shift + Enter` | Paste item / Paste as plain text |
| `Space` | Open inline **Quick Preview** (zoom images, OCR, edit text) |
| `Ctrl + S` *(in image preview)* | Save image as `.png` |
| `Ctrl + P` | Pin or unpin selected item |
| `Ctrl + C` | Copy selected item without closing |
| `Del` | Delete item (with **5-second Undo**) |
| `Tab` / `Shift + Tab` | Switch between **Clipboard / Pinned / Emoji / Symbols** |
| `F4` / `F10` / `Ctrl + ,` / `F1` | Type filter / Actions menu / Settings / Shortcuts |
| `Esc` | Clear search / Close preview / Hide popup |

---

## Contribute a translation

Copy [`locales/en.toml`](locales/en.toml) to `locales/<language-tag>.toml` (for example, `fr.toml` or `pt-BR.toml`). Set `name` to the language's **native name** and translate the values, not the keys. The next build includes the language in **Settings → Language** and in Windows language detection. No Rust or Slint edits, registration list, or extra files next to the EXE are needed.

- If Windows font fallback misses characters, set `font` next to `name` to a Windows font family (see `zh.toml`). This also applies to the native name in the language picker.
- Keep placeholders such as `{count}`, `{file}`, and `{error}`. You can reorder them.
- In `[counts]`, include `other` and the forms your language needs (`zero`, `one`, `two`, `few`, `many`). SparkClip selects the Unicode CLDR cardinal form for each number. Use only `other` when all forms are identical.
- Translate `[groups]` and `[glyphs]` for the picker. `[aliases]` is optional: add space-separated search terms under a glyph key or `screenshot`. Search covers all bundled languages at once.
- Run `cargo test --locked --test locales` before submitting. Missing entries use English while you work, but CI lists gaps and rejects incomplete catalogs.

The app remembers an explicit language choice. On first launch it tries the Windows UI language, then less specific language tags, then English. The separate Inno Setup wizard uses its own `.isl` files.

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
