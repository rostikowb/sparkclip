# SparkClip Privacy Policy

**Effective date:** January 1, 2027  
**Applies to:** SparkClip for Windows 11 (`https://github.com/rostikowb/sparkclip`)

SparkClip is designed to be **local-first, offline-capable, and zero-telemetry**. Your clipboard history, screenshots, snippets, OCR results, and QR payloads stay on your device and are never collected, sold, or uploaded by SparkClip.

---

## 1. Data Processed & Stored Locally

To function as a clipboard manager, SparkClip monitors the Windows clipboard while recording is active and stores the following data **exclusively on your local computer** under `%LOCALAPPDATA%\SparkClip\`:

- **Clipboard history (`history.db`):** Copied text, code, URLs, colors, file paths, metadata (timestamp, source application name), and optional custom titles you assign to pinned snippets.
- **Image cache (`images\`):** Copied screenshots/images saved as local PNGs and thumbnails so you can preview, paste, OCR, or scan QR codes from history.
- **Settings (`config.toml`):** Your local preferences (language, theme, shortcuts, history limit, retention period, excluded applications, pause state, and update-check preference).
- **Crash diagnostics (`crash.log`, only if a crash occurs):** Local panic/crash diagnostics stored on disk. Nothing is transmitted automatically.

---

## 2. Sensitive Data & Privacy Protections

SparkClip includes built-in safeguards to avoid recording sensitive clipboard content:

- **Password manager & Windows privacy markers:** When enabled (default), SparkClip automatically ignores clipboard items marked with `ExcludeClipboardContentFromMonitorProcessing`, `CanIncludeInClipboardHistory = 0`, `Clipboard Viewer Ignore`, or `org.nspasteboard.ConcealedType` (used by KeePassXC, 1Password, Bitwarden, and similar apps).
- **Excluded applications:** You can exclude specific `.exe` applications in **Settings → Privacy** so nothing copied from them is recorded.
- **Pause recording:** You can pause clipboard capture for a timed duration (`5m`, `15m`, `30m`, `1h`) or indefinitely (`Until I resume`), persisted across restarts.
- **Sensitive QR codes (Wi-Fi passwords & `otpauth://` 2FA):** Offline QR code decoding runs strictly on demand inside Quick Preview. Decoded QR payloads are never auto-inserted into `history.db`; Wi-Fi passwords and `otpauth://` 2FA secrets are masked/redacted on screen, excluded from Editor OCR fallback, and written back to the Windows clipboard with `ExcludeClipboardContentFromMonitorProcessing`, `CanIncludeInClipboardHistory = 0`, and `CanUploadToCloudClipboard = 0`.
- **Fail-closed Safe Mode:** If `config.toml` is corrupted or missing alongside an existing `history.db`, SparkClip pauses clipboard capture and blocks automatic pruning until you explicitly review and confirm your privacy settings.

---

## 3. Offline Processing (OCR & QR Scanning)

- **OCR (`Extract text`):** Uses Windows 11's built-in local `Windows.Media.Ocr` API and locally installed Windows language packs. Images are never sent to any external OCR service.
- **QR scanning:** Runs locally in-process using pure Rust (`rqrr`) with zero network calls.

---

## 4. Network Access (Zero Telemetry)

SparkClip collects **no telemetry, analytics, crash reports, advertising identifiers, or usage statistics**.

The only network connections SparkClip can make are:

1. **Optional Update Checks (GitHub Releases):** By default, SparkClip checks `https://api.github.com/repos/rostikowb/sparkclip/releases/latest` at most once every 24 hours (or when you click **Check for updates**). You can disable automatic update checks anytime in **Settings**. When you choose to install an update, SparkClip downloads the official release installer and `SHA256SUMS.txt` from `github.com/rostikowb/sparkclip/releases`. GitHub's standard privacy practices apply to those HTTPS requests.
2. **Explicit User-Initiated Links:** Opening a copied web URL (`http://` / `https://`) or clicking **Report a bug** opens your default browser only when you explicitly click the action. Prefilled bug-report links contain only app version, OS/arch metadata, and optional crash diagnostics — never your clipboard history.

---

## 5. Retention, Control & Deletion

You have full control over all locally stored data:

- Delete individual clips (`Del`) or clear all unpinned history at any time from the app.
- Configure item count limits (`100`, `250`, `500`, `1,000`, or `Unlimited`) and automatic age retention (`7`, `30`, `90` days, or `Never`) in **Settings**.
- Permanently erase all SparkClip data at any time by closing SparkClip and deleting the `%LOCALAPPDATA%\SparkClip\` folder.

---

## 6. Contact

For privacy questions or security reports, please open an issue at:  
`https://github.com/rostikowb/sparkclip/issues`
