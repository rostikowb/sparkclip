use crate::i18n::Language;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

/// When true, `Config::load_checked()` encountered a corrupted, empty, or unexpectedly missing
/// `config.toml` alongside an existing database. In safe mode, implicit `Config::save()` calls
/// (e.g. recent emoji, theme, update timestamps) never overwrite `config.toml` with defaults.
static CONFIG_SAFE_MODE: AtomicBool = AtomicBool::new(false);

pub fn detect_system_locale_tag() -> String {
    use windows::Win32::Globalization::{
        GetUserDefaultLocaleName, GetUserDefaultUILanguage, LCIDToLocaleName,
    };

    let mut buf = [0u16; 85]; // LOCALE_NAME_MAX_LENGTH
    let len = unsafe {
        let ui_lang = GetUserDefaultUILanguage();
        let n = LCIDToLocaleName(u32::from(ui_lang), Some(&mut buf), 0);
        if n > 0 {
            n as usize
        } else {
            GetUserDefaultLocaleName(&mut buf) as usize
        }
    };
    if len == 0 {
        return String::new();
    }
    let slice_len = len.min(buf.len());
    let end = buf[..slice_len]
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(slice_len);
    String::from_utf16_lossy(&buf[..end])
}

pub fn detect_system_language() -> Language {
    let tag = detect_system_locale_tag();
    if tag.is_empty() {
        Language::EN
    } else {
        Language::from_locale_tag(&tag)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    System,
    Dark,
    Light,
}

impl ThemeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "dark" => Self::Dark,
            "light" => Self::Light,
            _ => Self::System,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MaterialMode {
    Mica,
    Acrylic,
    Solid,
}

impl MaterialMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mica => "mica",
            Self::Acrylic => "acrylic",
            Self::Solid => "solid",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "acrylic" => Self::Acrylic,
            "solid" => Self::Solid,
            _ => Self::Mica,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AccentMode {
    Auto,
    Blue,
    Iris,
    Mint,
    Rose,
}

impl AccentMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Blue => "blue",
            Self::Iris => "iris",
            Self::Mint => "mint",
            Self::Rose => "rose",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "blue" => Self::Blue,
            "iris" => Self::Iris,
            "mint" => Self::Mint,
            "rose" => Self::Rose,
            _ => Self::Auto,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WindowPosition {
    Cursor,
    Caret,
    Center,
    Corner,
}

impl WindowPosition {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cursor => "cursor",
            Self::Caret => "caret",
            Self::Center => "center",
            Self::Corner => "corner",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MoveToTopMode {
    Off,
    Unpinned,
    All,
}

impl MoveToTopMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Unpinned => "unpinned",
            Self::All => "all",
        }
    }

    pub fn cycle(self) -> Self {
        match self {
            Self::Off => Self::Unpinned,
            Self::Unpinned => Self::All,
            Self::All => Self::Off,
        }
    }

    pub fn should_promote(self, pinned: bool) -> bool {
        match self {
            Self::Off => false,
            Self::Unpinned => !pinned,
            Self::All => true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PauseMode {
    #[default]
    Recording,
    Indefinite,
    Until,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PauseState {
    #[default]
    Recording,
    Indefinite,
    Until(i64),
}

impl PauseState {
    pub fn is_paused(self) -> bool {
        !matches!(self, Self::Recording)
    }
}

/// Evaluates a persisted `PauseState` against the current wall-clock Unix timestamp on startup.
/// Returns `(effective_state, expired_on_startup)`.
pub fn resolve_startup_pause_state(persisted: PauseState, now_secs: i64) -> (PauseState, bool) {
    match persisted {
        PauseState::Recording => (PauseState::Recording, false),
        PauseState::Indefinite => (PauseState::Indefinite, false),
        PauseState::Until(until) => {
            if until > now_secs {
                (PauseState::Until(until), false)
            } else {
                (PauseState::Recording, true)
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Persisted FIRST (before `lang` and privacy fields) ONLY while a corrupted/missing
    /// config is awaiting explicit user confirmation. Placing it at the top of `config.toml`
    /// ensures prefix truncation can never silently clear Safe Mode (R4-04).
    /// Skipped during normal serialization so standard `config.toml` files remain clean.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needs_privacy_confirmation: bool,
    pub lang: Language,
    pub theme: ThemeMode,
    pub material: MaterialMode,
    pub accent: AccentMode,
    pub hotkey: String,
    pub emoji_hotkey: String,
    pub replace_win_emoji: bool,
    pub position: WindowPosition,
    pub startup: bool,
    pub elevated_mode: bool,
    pub dismissed_admin_tip: bool,
    pub disable_win_clipboard: bool,
    pub history_limit: usize,
    pub retention_days: u32,
    pub move_to_top_on_use: MoveToTopMode,
    pub ignore_passwords: bool,
    pub excluded_apps: Vec<String>,
    #[serde(default)]
    pub pause_mode: PauseMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause_until: Option<i64>,
    pub recent_emoji: Vec<String>,
    pub recent_symbols: Vec<String>,
    pub check_updates: bool,
    pub skipped_version: String,
    pub last_update_check: i64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            lang: Language::EN,
            theme: ThemeMode::System,
            material: MaterialMode::Mica,
            accent: AccentMode::Auto,
            hotkey: "Win+V".to_string(),
            emoji_hotkey: "Alt+Period".to_string(),
            replace_win_emoji: true,
            position: WindowPosition::Cursor,
            startup: false,
            elevated_mode: false,
            dismissed_admin_tip: false,
            disable_win_clipboard: false,
            history_limit: 500,
            retention_days: 30,
            move_to_top_on_use: MoveToTopMode::Off,
            ignore_passwords: true,
            excluded_apps: vec![
                "KeePassXC.exe".to_string(),
                "1Password.exe".to_string(),
                "Bitwarden.exe".to_string(),
                "KeePass.exe".to_string(),
            ],
            pause_mode: PauseMode::Recording,
            pause_until: None,
            recent_emoji: vec![
                "🔥", "❤️", "👍", "😂", "✨", "🙌", "🚀", "😊",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            recent_symbols: vec!["→", "—", "₴", "✓", "©", "•", "±", "∞"]
                .into_iter()
                .map(String::from)
                .collect(),
            check_updates: true,
            skipped_version: String::new(),
            last_update_check: 0,
            needs_privacy_confirmation: false,
        }
    }
}

impl Config {
    pub fn config_dir() -> PathBuf {
        if let Some(custom) = std::env::var_os("SPARKCLIP_CONFIG_DIR").filter(|v| !v.is_empty()) {
            return PathBuf::from(custom);
        }
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("SparkClip")
    }

    pub fn data_dir() -> PathBuf {
        if let Some(custom) = std::env::var_os("SPARKCLIP_DATA_DIR").filter(|v| !v.is_empty()) {
            return PathBuf::from(custom);
        }
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("SparkClip")
    }

    pub fn config_path() -> PathBuf {
        Self::config_dir().join("config.toml")
    }

    pub fn db_path() -> PathBuf {
        Self::data_dir().join("history.db")
    }

    pub fn images_dir() -> PathBuf {
        Self::data_dir().join("images")
    }

    pub fn crash_log_path() -> PathBuf {
        Self::data_dir().join("crash.log")
    }
}

pub struct ConfigLoadResult {
    pub config: Config,
    pub corrupted: bool,
}

fn is_inno_bootstrap_table(table: &toml::Table) -> bool {
    !table.is_empty() && table.keys().all(|k| k == "lang" || k == "startup")
}

/// With existing history, only trust a canonical two-field installer config. `theme`
/// sits between these keys in a full config, so a truncated prefix cannot match.
/// Only codes actually written by sparkclip.iss qualify. Adding an app translation
/// must not change which damaged configs can enable recording and retention pruning.
fn is_exact_inno_bootstrap_table(table: &toml::Table) -> bool {
    table.len() == 2
        && table.get("startup").is_some_and(toml::Value::is_bool)
        && matches!(
            table.get("lang").and_then(toml::Value::as_str),
            Some(
                "en" | "uk"
                    | "zh"
                    | "pl"
                    | "de"
                    | "es"
                    | "fr"
                    | "pt"
                    | "it"
                    | "ja"
                    | "tr"
                    | "cs"
                    | "da"
                    | "nl"
                    | "fi"
                    | "nb"
            )
        )
}

/// Safety-critical top, privacy/retention, and tail fields present in every full SparkClip
/// config from v0.1.0 onward. Requiring both the top (`lang`), middle privacy/retention keys,
/// and tail (`last_update_check`) guarantees both prefix and suffix truncation trigger Safe Mode.
fn has_required_safety_keys(table: &toml::Table) -> bool {
    table.contains_key("lang")
        && table.contains_key("history_limit")
        && table.contains_key("retention_days")
        && table.contains_key("ignore_passwords")
        && table.contains_key("excluded_apps")
        && table.contains_key("last_update_check")
}

impl Config {
    /// Truly non-destructive defaults used when entering Safe Mode so that if the user later
    /// confirms settings without inspecting retention limits, existing history (even >1000 items)
    /// is never pruned (`0` = unlimited items, `0` = never auto-clear).
    pub fn safe_mode_defaults() -> Self {
        Self {
            history_limit: 0,
            retention_days: 0,
            needs_privacy_confirmation: true,
            ..Self::default()
        }
    }

    pub fn load_checked_from(
        path: &std::path::Path,
        existing_db_path: Option<&std::path::Path>,
    ) -> ConfigLoadResult {
        Self::load_checked_from_with_detector(path, existing_db_path, detect_system_language)
    }

    fn load_checked_from_with_detector<F>(
        path: &std::path::Path,
        existing_db_path: Option<&std::path::Path>,
        detect_lang: F,
    ) -> ConfigLoadResult
    where
        F: FnOnce() -> Language,
    {
        let db_exists = existing_db_path.is_some_and(|db| db.exists());
        match fs::read_to_string(path) {
            Ok(raw) => {
                if raw.trim().is_empty() {
                    let backup = path.with_extension("toml.corrupt");
                    let _ = fs::copy(path, &backup);
                    return ConfigLoadResult {
                        config: Self::safe_mode_defaults(),
                        corrupted: true,
                    };
                }
                let Ok(table) = raw.parse::<toml::Table>() else {
                    let backup = path.with_extension("toml.corrupt");
                    let _ = fs::copy(path, &backup);
                    return ConfigLoadResult {
                        config: Self::safe_mode_defaults(),
                        corrupted: true,
                    };
                };
                if table.is_empty() {
                    let backup = path.with_extension("toml.corrupt");
                    let _ = fs::copy(path, &backup);
                    return ConfigLoadResult {
                        config: Self::safe_mode_defaults(),
                        corrupted: true,
                    };
                }

                let is_complete = has_required_safety_keys(&table);
                let is_inno = is_exact_inno_bootstrap_table(&table)
                    || (!db_exists && is_inno_bootstrap_table(&table));
                if !is_complete && !is_inno {
                    let backup = path.with_extension("toml.corrupt");
                    let _ = fs::copy(path, &backup);
                    return ConfigLoadResult {
                        config: Self::safe_mode_defaults(),
                        corrupted: true,
                    };
                }

                match toml::from_str::<Config>(&raw) {
                    Ok(mut cfg) => {
                        if !is_complete {
                            // Inno omits lang when its English fallback may mask an app-only locale.
                            if !db_exists && !table.contains_key("lang") {
                                cfg.lang = detect_lang();
                            }
                            if !db_exists && !table.contains_key("move_to_top_on_use") {
                                cfg.move_to_top_on_use = MoveToTopMode::Unpinned;
                            }
                            // Hydrate minimal Inno Setup bootstrap config to full schema on disk
                            let _ = cfg.save_to(path);
                        }
                        let still_safe_mode = cfg.needs_privacy_confirmation;
                        ConfigLoadResult {
                            config: cfg,
                            corrupted: still_safe_mode,
                        }
                    }
                    Err(_) => {
                        let backup = path.with_extension("toml.corrupt");
                        let _ = fs::copy(path, &backup);
                        ConfigLoadResult {
                            config: Self::safe_mode_defaults(),
                            corrupted: true,
                        }
                    }
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                // If history.db already exists, a missing config.toml is unexpected -> enter safe mode
                if db_exists {
                    return ConfigLoadResult {
                        config: Self::safe_mode_defaults(),
                        corrupted: true,
                    };
                }
                let cfg = Self {
                    lang: detect_lang(),
                    move_to_top_on_use: MoveToTopMode::Unpinned,
                    ..Self::default()
                };
                let _ = cfg.save_to(path);
                ConfigLoadResult {
                    config: cfg,
                    corrupted: false,
                }
            }
            Err(_) => ConfigLoadResult {
                config: Self::safe_mode_defaults(),
                corrupted: true,
            },
        }
    }

    pub fn load_checked() -> ConfigLoadResult {
        let res = Self::load_checked_from(&Self::config_path(), Some(&Self::db_path()));
        CONFIG_SAFE_MODE.store(res.corrupted, Ordering::SeqCst);
        res
    }

    pub fn is_safe_mode() -> bool {
        CONFIG_SAFE_MODE.load(Ordering::SeqCst)
    }

    /// Writes configuration strictly atomically via temp file + sync + rename.
    /// Never falls back to in-place truncation, so an interrupted write preserves the prior file.
    pub fn save_to(&self, target: &std::path::Path) -> std::io::Result<()> {
        let dir = target.parent().unwrap_or_else(|| std::path::Path::new("."));
        fs::create_dir_all(dir)?;
        let content = toml::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let tmp = dir.join(format!("config.toml.tmp.{}", std::process::id()));
        {
            use std::io::Write;
            let mut f = fs::File::create(&tmp)?;
            f.write_all(content.as_bytes())?;
            f.sync_all()?;
        }
        if let Err(e) = fs::rename(&tmp, target) {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        Ok(())
    }

    /// Saves non-critical background state (recent emoji/symbols, update timestamp, dismissed tip)
    /// unless running in corrupted-config safe mode. Returns `Ok(false)` when skipped in safe mode.
    pub fn save_implicit(&self) -> std::io::Result<bool> {
        if CONFIG_SAFE_MODE.load(Ordering::SeqCst) {
            return Ok(false);
        }
        self.save_to(&Self::config_path())?;
        Ok(true)
    }

    /// Explicitly persists user settings atomically to disk.
    /// Never returns `Ok(())` without writing to disk.
    /// If `self.needs_privacy_confirmation` is true (still awaiting explicit Safe Mode
    /// confirmation), keeps `CONFIG_SAFE_MODE = true` so capture remains paused and pruning
    /// stays blocked even across restarts while preserving the user's explicit edits (R3-01).
    pub fn save_explicit(&self) -> std::io::Result<()> {
        self.save_explicit_to(&Self::config_path())
    }

    pub fn save_explicit_to(&self, target: &std::path::Path) -> std::io::Result<()> {
        self.save_to(target)?;
        CONFIG_SAFE_MODE.store(self.needs_privacy_confirmation, Ordering::SeqCst);
        Ok(())
    }

    /// Explicitly confirms privacy & retention settings in Safe Mode, clears
    /// `needs_privacy_confirmation`, writes atomically, and exits Safe Mode ONLY if
    /// the write succeeds.
    pub fn confirm_safe_mode(&mut self) -> std::io::Result<()> {
        self.confirm_safe_mode_to(&Self::config_path())
    }

    pub fn confirm_safe_mode_to(&mut self, target: &std::path::Path) -> std::io::Result<()> {
        let mut candidate = self.clone();
        candidate.needs_privacy_confirmation = false;
        candidate.save_to(target)?;
        self.needs_privacy_confirmation = false;
        CONFIG_SAFE_MODE.store(false, Ordering::SeqCst);
        Ok(())
    }

    pub fn persisted_pause_state(&self) -> PauseState {
        match self.pause_mode {
            PauseMode::Recording => PauseState::Recording,
            PauseMode::Indefinite => PauseState::Indefinite,
            PauseMode::Until => match self.pause_until {
                Some(ts) if ts > 0 => PauseState::Until(ts),
                // Fail closed: malformed "until" without a valid timestamp stays paused indefinitely.
                _ => PauseState::Indefinite,
            },
        }
    }

    pub fn set_persisted_pause_state(&mut self, state: PauseState) {
        match state {
            PauseState::Recording => {
                self.pause_mode = PauseMode::Recording;
                self.pause_until = None;
            }
            PauseState::Indefinite => {
                self.pause_mode = PauseMode::Indefinite;
                self.pause_until = None;
            }
            PauseState::Until(ts) => {
                self.pause_mode = PauseMode::Until;
                self.pause_until = Some(ts);
            }
        }
    }

    pub fn push_recent_emoji(&mut self, glyph: &str) {
        self.recent_emoji.retain(|g| g != glyph);
        self.recent_emoji.insert(0, glyph.to_string());
        self.recent_emoji.truncate(8);
    }

    pub fn push_recent_symbol(&mut self, glyph: &str) {
        self.recent_symbols.retain(|g| g != glyph);
        self.recent_symbols.insert(0, glyph.to_string());
        self.recent_symbols.truncate(8);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static SAFE_MODE_TEST_LOCK: Mutex<()> = Mutex::new(());

    struct SafeModeResetGuard(bool);
    impl Drop for SafeModeResetGuard {
        fn drop(&mut self) {
            CONFIG_SAFE_MODE.store(self.0, Ordering::SeqCst);
        }
    }

    #[test]
    fn load_checked_detects_corrupt_empty_truncated_and_missing_with_db_and_accepts_inno() {
        let _lock = SAFE_MODE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _restore = SafeModeResetGuard(CONFIG_SAFE_MODE.load(Ordering::SeqCst));

        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let fake_db = dir.path().join("history.db");

        // 1. Corrupted TOML syntax -> flagged corrupted, backup created, truly non-destructive defaults
        fs::write(&cfg_path, "history_limit = \"not_a_number\"\n").unwrap();
        let res = Config::load_checked_from(&cfg_path, None);
        assert!(res.corrupted);
        assert!(res.config.needs_privacy_confirmation);
        assert_eq!(res.config.history_limit, 0, "Safe Mode default must be unlimited (0)");
        assert_eq!(res.config.retention_days, 0, "Safe Mode default must never auto-clear (0)");
        assert!(cfg_path.with_extension("toml.corrupt").exists());

        // 2. Empty / whitespace / comments-only config -> flagged corrupted
        fs::write(&cfg_path, "   # only a comment\n").unwrap();
        let res_empty = Config::load_checked_from(&cfg_path, None);
        assert!(res_empty.corrupted);

        // 3. Truncated valid TOML (e.g. cut off after early UI keys) -> flagged corrupted!
        fs::write(&cfg_path, "lang = \"uk\"\ntheme = \"dark\"\n").unwrap();
        let res_trunc = Config::load_checked_from(&cfg_path, Some(&fake_db));
        assert!(res_trunc.corrupted, "Truncated valid TOML must trigger Safe Mode");

        // 4. Truncated valid TOML missing `excluded_apps` -> flagged corrupted!
        fs::write(
            &cfg_path,
            "lang = \"uk\"\nhistory_limit = 500\nretention_days = 30\nignore_passwords = true\n",
        )
        .unwrap();
        let res_trunc_priv = Config::load_checked_from(&cfg_path, Some(&fake_db));
        assert!(
            res_trunc_priv.corrupted,
            "Config missing excluded_apps must trigger Safe Mode"
        );

        // 5. Minimal Inno Setup fresh-install config (`lang` + `startup`) -> accepted cleanly & hydrated
        fs::write(&cfg_path, "lang = \"uk\"\r\nstartup = true\r\n").unwrap();
        let res_inno = Config::load_checked_from(&cfg_path, Some(&fake_db));
        assert!(!res_inno.corrupted, "Minimal Inno Setup config must remain compatible");
        assert!(!res_inno.config.needs_privacy_confirmation);
        assert_eq!(res_inno.config.lang.as_str(), "uk");
        assert!(res_inno.config.startup);
        // After hydration, full safety keys are now on disk and needs_privacy_confirmation is omitted
        let hydrated = fs::read_to_string(&cfg_path).unwrap();
        assert!(hydrated.contains("excluded_apps"));
        assert!(!hydrated.contains("needs_privacy_confirmation"));

        // 6. Missing config when history.db already exists -> flagged corrupted (safe mode)
        let _ = fs::remove_file(&cfg_path);
        fs::write(&fake_db, b"sqlite").unwrap();
        let res_missing = Config::load_checked_from(&cfg_path, Some(&fake_db));
        assert!(res_missing.corrupted);
        assert!(
            !cfg_path.exists(),
            "Must not overwrite missing config when DB already exists"
        );

        // 7. Editing settings in Safe Mode (e.g. adding notepad.exe or changing lang) persists
        //    to disk across restart WITHOUT silently exiting Safe Mode until explicit confirm (R3-01).
        CONFIG_SAFE_MODE.store(true, Ordering::SeqCst);
        let mut cfg = Config::safe_mode_defaults();
        cfg.lang = Language::from_locale_tag("uk");
        cfg.excluded_apps.push("notepad.exe".into());
        cfg.save_explicit_to(&cfg_path).unwrap();
        assert!(
            Config::is_safe_mode(),
            "Explicit edit before Confirm must keep Safe Mode active"
        );

        let restarted = Config::load_checked_from(&cfg_path, Some(&fake_db));
        assert!(
            restarted.corrupted,
            "Restart before Confirm must stay in Safe Mode (capture paused)"
        );
        assert_eq!(restarted.config.lang.as_str(), "uk");
        assert!(
            restarted.config.excluded_apps.iter().any(|e| e == "notepad.exe"),
            "User-added excluded app must persist across restart in Safe Mode"
        );

        // 8. Safe Mode config serializes `needs_privacy_confirmation = true` FIRST, and
        //    even if truncated right after `excluded_apps`, Safe Mode is NEVER silently cleared (R4-04).
        let raw_safe = fs::read_to_string(&cfg_path).unwrap();
        let pos_flag = raw_safe
            .find("needs_privacy_confirmation = true")
            .expect("needs_privacy_confirmation must be serialized");
        let pos_lang = raw_safe.find("lang =").expect("lang must be serialized");
        let pos_excl = raw_safe
            .find("excluded_apps =")
            .expect("excluded_apps must be serialized");
        assert!(
            pos_flag < pos_lang && pos_lang < pos_excl,
            "needs_privacy_confirmation must be serialized at the top before lang and excluded_apps"
        );
        let after_excl_end = raw_safe[pos_excl..]
            .find(']')
            .map(|i| pos_excl + i + 1)
            .expect("closing bracket of excluded_apps");
        let truncated_after_excl = &raw_safe[..after_excl_end];
        let trunc_path = dir.path().join("config_trunc.toml");
        fs::write(&trunc_path, truncated_after_excl).unwrap();
        let res_trunc_safe = Config::load_checked_from(&trunc_path, Some(&fake_db));
        assert!(
            res_trunc_safe.corrupted && res_trunc_safe.config.needs_privacy_confirmation,
            "Config truncated after excluded_apps must stay in Safe Mode"
        );

        // 9. Authentic v0.1.0 full config (no newer fields, has lang + privacy + last_update_check)
        //    loads cleanly without entering Safe Mode.
        let v010_toml = concat!(
            "lang = \"uk\"\n",
            "theme = \"dark\"\n",
            "material = \"mica\"\n",
            "accent = \"auto\"\n",
            "hotkey = \"Win+V\"\n",
            "emoji_hotkey = \"Alt+Period\"\n",
            "position = \"cursor\"\n",
            "startup = true\n",
            "history_limit = 500\n",
            "retention_days = 30\n",
            "ignore_passwords = true\n",
            "excluded_apps = [\"KeePassXC.exe\"]\n",
            "recent_emoji = [\"🔥\"]\n",
            "recent_symbols = [\"→\"]\n",
            "check_updates = true\n",
            "skipped_version = \"\"\n",
            "last_update_check = 0\n",
        );
        let v010_path = dir.path().join("config_v010.toml");
        fs::write(&v010_path, v010_toml).unwrap();
        let res_v010 = Config::load_checked_from(&v010_path, Some(&fake_db));
        assert!(!res_v010.corrupted, "Authentic v0.1.0 config must load cleanly");
        assert_eq!(res_v010.config.lang.as_str(), "uk");
        assert_eq!(res_v010.config.history_limit, 500);

        // 10. Failed Safe Mode confirmation (e.g. target path is a directory) MUST keep Safe Mode active
        let mut failing = restarted.config.clone();
        let bad_target = dir.path().join("unwritable_dir_target");
        fs::create_dir_all(&bad_target).unwrap();
        assert!(failing.confirm_safe_mode_to(&bad_target).is_err());
        assert!(failing.needs_privacy_confirmation);
        assert!(
            Config::is_safe_mode(),
            "Failed confirm_safe_mode_to must never exit Safe Mode"
        );

        // 11. Explicit Safe Mode confirmation clears flag, persists cleanly, and exits Safe Mode
        let mut confirmed = restarted.config;
        confirmed.history_limit = 250;
        confirmed.retention_days = 90;
        confirmed.confirm_safe_mode_to(&cfg_path).unwrap();
        assert!(!Config::is_safe_mode(), "confirm_safe_mode_to must exit Safe Mode on Ok");
        let loaded = Config::load_checked_from(&cfg_path, Some(&fake_db));
        assert!(!loaded.corrupted);
        assert!(!loaded.config.needs_privacy_confirmation);
        assert_eq!(loaded.config.history_limit, 250);
        assert_eq!(loaded.config.retention_days, 90);
        assert!(loaded.config.excluded_apps.iter().any(|e| e == "notepad.exe"));
    }

    #[test]
    fn existing_history_requires_canonical_installer_bootstrap() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let db = dir.path().join("history.db");
        fs::write(&db, b"sqlite").unwrap();
        let load = || {
            Config::load_checked_from_with_detector(&path, Some(&db), || {
                panic!("must not detect a language with existing history")
            })
        };

        for raw in [
            "startup = true",
            "lang = 'en'",
            "lang = 'qzz'\nstartup = true",
            "lang = 'auto'\nstartup = true",
            "lang = ''\nstartup = false",
            "lang = ' uk '\nstartup = false",
            "lang = 'EN'\nstartup = true",
            "lang = 1\nstartup = true",
            "lang = 'en'\nstartup = 'false'",
            "lang = 'en'\nstartup = true\nexcluded_apps = []",
            "lang = 'uk'\nstartup = tr",
        ] {
            fs::write(&path, raw).unwrap();
            let res = load();
            assert!(res.corrupted && res.config.needs_privacy_confirmation, "{raw}");
            assert_eq!(fs::read_to_string(&path).unwrap(), raw);
        }

        for code in [
            "en", "uk", "zh", "pl", "de", "es", "fr", "pt", "it", "ja", "tr", "cs", "da", "nl",
            "fi", "nb",
        ] {
            let lang = Language::lookup(code).unwrap();
            let raw = format!("lang = \"{code}\"\r\nstartup = false\r\n");
            fs::write(&path, raw).unwrap();
            let res = load();
            assert!(!res.corrupted);
            assert_eq!(res.config.lang, lang);
            assert!(!res.config.startup);
            let hydrated = fs::read_to_string(&path).unwrap();
            assert!(has_required_safety_keys(&hydrated.parse().unwrap()));
        }
    }

    #[test]
    fn unknown_language_in_full_config_preserves_privacy_and_retention() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let db = dir.path().join("history.db");
        fs::write(&db, b"sqlite").unwrap();
        for needs_privacy_confirmation in [false, true] {
            let cfg = Config {
                needs_privacy_confirmation,
                history_limit: 77,
                retention_days: 3,
                ignore_passwords: false,
                excluded_apps: vec!["private.exe".into()],
                ..Config::default()
            };
            let mut table = toml::Table::try_from(&cfg).unwrap();
            table.insert("lang".into(), "qzz".into());
            let raw = toml::to_string(&table).unwrap();
            fs::write(&path, &raw).unwrap();
            let res = Config::load_checked_from_with_detector(&path, Some(&db), || {
                panic!("an existing config must not trigger locale detection")
            });
            assert_eq!(res.corrupted, needs_privacy_confirmation);
            assert_eq!(res.config.needs_privacy_confirmation, needs_privacy_confirmation);
            assert_eq!(res.config.lang, Language::EN);
            assert_eq!(res.config.history_limit, cfg.history_limit);
            assert_eq!(res.config.retention_days, cfg.retention_days);
            assert!(!res.config.ignore_passwords);
            assert_eq!(res.config.excluded_apps, cfg.excluded_apps);
            assert_eq!(fs::read_to_string(&path).unwrap(), raw);
        }
    }

    #[test]
    fn fresh_install_detects_once_unless_installer_supplies_language() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let db = dir.path().join("history.db");
        let reload = || {
            Config::load_checked_from_with_detector(&path, Some(&db), || {
                panic!("must not replace a saved language")
            })
        };

        for bootstrap in [None, Some("startup = true\r\n")] {
            if let Some(raw) = bootstrap {
                fs::write(&path, raw).unwrap();
            }
            let fresh = Config::load_checked_from_with_detector(&path, Some(&db), || {
                Language::from_locale_tag("uk-UA")
            });
            assert!(!fresh.corrupted);
            assert_eq!(fresh.config.lang.as_str(), "uk");
            let persisted = reload();
            assert!(!persisted.corrupted);
            assert_eq!(persisted.config.lang, fresh.config.lang);
            assert_eq!(persisted.config.startup, bootstrap.is_some());
        }

        fs::write(&path, "lang = 'en'\nstartup = true").unwrap();
        let explicit = reload();
        assert!(!explicit.corrupted);
        assert_eq!(explicit.config.lang, Language::EN);
        assert!(explicit.config.startup);
    }

    #[test]
    fn windows_locale_mapping() {
        assert_eq!(Language::from_locale_tag("zh-CN").as_str(), "zh");
        assert_eq!(Language::from_locale_tag("zh-TW").as_str(), "zh-hant");
        assert_eq!(Language::from_locale_tag("zh-HK").as_str(), "zh-hant");
        assert_eq!(Language::from_locale_tag("zh-Hant-TW").as_str(), "zh-hant");
        assert_eq!(Language::from_locale_tag("zh-TW-x-test").as_str(), "zh-hant");
        assert_eq!(Language::from_locale_tag("nb-NO").as_str(), "nb");
        assert_eq!(Language::from_locale_tag("nn-NO").as_str(), "nb");
        assert_eq!(Language::from_locale_tag("ka-GE").as_str(), "ka");
        assert_eq!(Language::from_locale_tag("hy-AM").as_str(), "hy");
        assert_eq!(Language::from_locale_tag("kk-KZ").as_str(), "kk");
        assert_eq!(Language::from_locale_tag("az-Latn-AZ").as_str(), "az");
        assert_eq!(Language::from_locale_tag("en-US").as_str(), "en");
        assert_eq!(Language::from_locale_tag("qzz-ZZ"), Language::EN);
        let detected = detect_system_language();
        assert!(Language::all().any(|lang| lang == detected));
    }

    #[test]
    fn move_to_top_mode_helpers_and_serde() {
        assert_eq!(MoveToTopMode::Off.as_str(), "off");
        assert_eq!(MoveToTopMode::Unpinned.as_str(), "unpinned");
        assert_eq!(MoveToTopMode::All.as_str(), "all");

        assert_eq!(MoveToTopMode::Off.cycle(), MoveToTopMode::Unpinned);
        assert_eq!(MoveToTopMode::Unpinned.cycle(), MoveToTopMode::All);
        assert_eq!(MoveToTopMode::All.cycle(), MoveToTopMode::Off);

        assert!(!MoveToTopMode::Off.should_promote(false));
        assert!(!MoveToTopMode::Off.should_promote(true));
        assert!(MoveToTopMode::Unpinned.should_promote(false));
        assert!(!MoveToTopMode::Unpinned.should_promote(true));
        assert!(MoveToTopMode::All.should_promote(false));
        assert!(MoveToTopMode::All.should_promote(true));

        for (mode, expected) in [
            (MoveToTopMode::Off, "move_to_top_on_use = \"off\""),
            (MoveToTopMode::Unpinned, "move_to_top_on_use = \"unpinned\""),
            (MoveToTopMode::All, "move_to_top_on_use = \"all\""),
        ] {
            let cfg = Config {
                move_to_top_on_use: mode,
                ..Config::default()
            };
            let serialized = toml::to_string(&cfg).unwrap();
            assert!(serialized.contains(expected), "{serialized}");
            let deserialized: Config = toml::from_str(&serialized).unwrap();
            assert_eq!(deserialized.move_to_top_on_use, mode);
        }
    }

    #[test]
    fn move_to_top_defaults_across_startup_paths() {
        // 1. Fresh install (no config.toml, no history.db) -> Unpinned and persisted
        {
            let dir = tempfile::tempdir().unwrap();
            let cfg_path = dir.path().join("config.toml");
            let db_path = dir.path().join("history.db");

            let fresh = Config::load_checked_from_with_detector(&cfg_path, Some(&db_path), || {
                Language::EN
            });
            assert!(!fresh.corrupted);
            assert_eq!(fresh.config.move_to_top_on_use, MoveToTopMode::Unpinned);
            let persisted = fs::read_to_string(&cfg_path).unwrap();
            assert!(persisted.contains("move_to_top_on_use = \"unpinned\""));

            let reloaded = Config::load_checked_from_with_detector(&cfg_path, Some(&db_path), || {
                panic!("must not re-detect language after persistence")
            });
            assert!(!reloaded.corrupted);
            assert_eq!(reloaded.config.move_to_top_on_use, MoveToTopMode::Unpinned);
        }

        // 2. Fresh Inno Setup bootstrap without history.db -> Unpinned and hydrated
        for raw in ["startup = true\r\n", "lang = \"uk\"\r\nstartup = false\r\n"] {
            let dir = tempfile::tempdir().unwrap();
            let cfg_path = dir.path().join("config.toml");
            let db_path = dir.path().join("history.db");
            fs::write(&cfg_path, raw).unwrap();

            let res = Config::load_checked_from_with_detector(&cfg_path, Some(&db_path), || {
                Language::EN
            });
            assert!(!res.corrupted);
            assert_eq!(res.config.move_to_top_on_use, MoveToTopMode::Unpinned);
            let hydrated = fs::read_to_string(&cfg_path).unwrap();
            assert!(hydrated.contains("move_to_top_on_use = \"unpinned\""));
        }

        // 3. Legacy full config missing move_to_top_on_use -> Off, no Safe Mode
        {
            let dir = tempfile::tempdir().unwrap();
            let cfg_path = dir.path().join("config.toml");
            let db_path = dir.path().join("history.db");
            fs::write(&db_path, b"sqlite").unwrap();
            let legacy_toml = concat!(
                "lang = \"en\"\n",
                "history_limit = 500\n",
                "retention_days = 30\n",
                "ignore_passwords = true\n",
                "excluded_apps = [\"KeePassXC.exe\"]\n",
                "last_update_check = 0\n",
            );
            fs::write(&cfg_path, legacy_toml).unwrap();

            let res = Config::load_checked_from_with_detector(&cfg_path, Some(&db_path), || {
                panic!("existing full config must not detect language")
            });
            assert!(!res.corrupted);
            assert_eq!(res.config.move_to_top_on_use, MoveToTopMode::Off);
        }

        // 4. Inno Setup bootstrap alongside existing history.db -> Off, no Safe Mode
        {
            let dir = tempfile::tempdir().unwrap();
            let cfg_path = dir.path().join("config.toml");
            let db_path = dir.path().join("history.db");
            fs::write(&db_path, b"sqlite").unwrap();
            fs::write(&cfg_path, "lang = \"zh\"\r\nstartup = true\r\n").unwrap();

            let res = Config::load_checked_from_with_detector(&cfg_path, Some(&db_path), || {
                panic!("must not detect language when history.db exists")
            });
            assert!(!res.corrupted);
            assert_eq!(res.config.move_to_top_on_use, MoveToTopMode::Off);
            let hydrated = fs::read_to_string(&cfg_path).unwrap();
            assert!(hydrated.contains("move_to_top_on_use = \"off\""));
        }

        // 5. Safe Mode (missing config with existing history.db, and corrupted config) -> Off
        {
            let dir = tempfile::tempdir().unwrap();
            let cfg_path = dir.path().join("config.toml");
            let db_path = dir.path().join("history.db");
            fs::write(&db_path, b"sqlite").unwrap();

            let missing = Config::load_checked_from(&cfg_path, Some(&db_path));
            assert!(missing.corrupted);
            assert_eq!(missing.config.move_to_top_on_use, MoveToTopMode::Off);

            fs::write(&cfg_path, "not valid toml = [").unwrap();
            let corrupt = Config::load_checked_from(&cfg_path, Some(&db_path));
            assert!(corrupt.corrupted);
            assert_eq!(corrupt.config.move_to_top_on_use, MoveToTopMode::Off);
        }
    }

    #[test]
    fn pause_state_persists_all_three_states_and_resolves_expiry_on_startup() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let db_path = dir.path().join("history.db");
        fs::write(&db_path, b"sqlite").unwrap();

        // 1. Recording
        let mut cfg = Config::default();
        cfg.set_persisted_pause_state(PauseState::Recording);
        cfg.save_to(&cfg_path).unwrap();
        let raw = fs::read_to_string(&cfg_path).unwrap();
        assert!(raw.contains("pause_mode = \"recording\""));
        assert!(!raw.contains("pause_until"));
        let loaded = Config::load_checked_from(&cfg_path, Some(&db_path));
        assert!(!loaded.corrupted);
        assert_eq!(loaded.config.persisted_pause_state(), PauseState::Recording);

        // 2. Paused indefinitely
        cfg.set_persisted_pause_state(PauseState::Indefinite);
        cfg.save_to(&cfg_path).unwrap();
        let raw = fs::read_to_string(&cfg_path).unwrap();
        assert!(raw.contains("pause_mode = \"indefinite\""));
        assert!(!raw.contains("pause_until"));
        let loaded = Config::load_checked_from(&cfg_path, Some(&db_path));
        assert!(!loaded.corrupted);
        assert_eq!(loaded.config.persisted_pause_state(), PauseState::Indefinite);

        // 3. Paused until timestamp
        cfg.set_persisted_pause_state(PauseState::Until(1_900_000_000));
        cfg.save_to(&cfg_path).unwrap();
        let raw = fs::read_to_string(&cfg_path).unwrap();
        assert!(raw.contains("pause_mode = \"until\""));
        assert!(raw.contains("pause_until = 1900000000"));
        let loaded = Config::load_checked_from(&cfg_path, Some(&db_path));
        assert!(!loaded.corrupted);
        assert_eq!(
            loaded.config.persisted_pause_state(),
            PauseState::Until(1_900_000_000)
        );

        // 4. Malformed `pause_mode = "until"` without timestamp fails closed to Indefinite
        let bad_until = Config {
            pause_mode: PauseMode::Until,
            pause_until: None,
            ..Config::default()
        };
        assert_eq!(bad_until.persisted_pause_state(), PauseState::Indefinite);

        // 5. Startup expiry resolution
        assert_eq!(
            resolve_startup_pause_state(PauseState::Recording, 1_000),
            (PauseState::Recording, false)
        );
        assert_eq!(
            resolve_startup_pause_state(PauseState::Indefinite, 1_000),
            (PauseState::Indefinite, false)
        );
        assert_eq!(
            resolve_startup_pause_state(PauseState::Until(1_500), 1_000),
            (PauseState::Until(1_500), false)
        );
        assert_eq!(
            resolve_startup_pause_state(PauseState::Until(1_000), 1_000),
            (PauseState::Recording, true)
        );
        assert_eq!(
            resolve_startup_pause_state(PauseState::Until(900), 1_000),
            (PauseState::Recording, true)
        );
    }
}
