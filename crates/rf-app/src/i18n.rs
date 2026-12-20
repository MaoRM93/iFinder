//! UI language. Internal string keys trace back to the upstream table (`i18n_en::EN`),
//! while supported user-facing languages are English, Simplified Chinese (`zh-Hans`), and
//! Traditional Chinese (`zh-Hant`) via `locales/<code>.json` (embedded at build time).
//!
//! `t!("Yeni klasör")` returns the string for the active language. Everything is looked up at
//! render time (nothing is cached at startup), so switching the language only needs a window
//! refresh. Strings produced on worker threads (e.g. date-group labels in a finished listing)
//! are translated again where they are drawn, via [`td`].
//!
//! A locale file maps ids to text: the id of a key is its FNV-1a 32 hash in hex
//! (`locales/_source.json` lists every key with its id). Missing entries fall back to English.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{LazyLock, OnceLock};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

include!(concat!(env!("OUT_DIR"), "/locales.rs"));

/// The language setting. `Other(i)` is `LOCALES[i]` (`zh-Hans` / `zh-Hant`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Lang {
    /// Follow the system's first preferred language (not its region).
    #[default]
    System,
    En,
    Other(u16),
}

impl Lang {
    /// "system", "en", or a locale code ("zh-Hans", "zh-Hant").
    pub fn code(self) -> &'static str {
        match self {
            Lang::System => "system",
            Lang::En => "en",
            Lang::Other(i) => LOCALES.get(i as usize).map_or("en", |l| l.0),
        }
    }

    pub fn from_code(code: &str) -> Lang {
        match code {
            "system" => Lang::System,
            "en" | "en-US" | "en-GB" => Lang::En,
            c => LOCALES
                .iter()
                .position(|l| l.0.eq_ignore_ascii_case(c))
                .map_or(Lang::System, |i| Lang::Other(i as u16)),
        }
    }

    /// `System` resolved to a concrete language.
    pub fn resolve(self) -> Lang {
        match self {
            Lang::System => system_lang(),
            other => other,
        }
    }

    /// The language's own name for itself ("English", "简体中文", "繁體中文").
    pub fn native_name(self) -> &'static str {
        match self {
            Lang::System => "",
            Lang::En => "English",
            Lang::Other(_) => {
                let code = self.code();
                NATIVE.iter().find(|n| n.0 == code).map_or(code, |n| n.1)
            }
        }
    }

    /// Supported languages: English, Simplified Chinese, Traditional Chinese.
    pub fn all() -> Vec<Lang> {
        let mut v = vec![Lang::En];
        let mut others: Vec<Lang> = (0..LOCALES.len() as u16).map(Lang::Other).collect();
        others.sort_by_key(|l| l.code());
        v.extend(others);
        v
    }
}

impl Serialize for Lang {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.code())
    }
}

impl<'de> Deserialize<'de> for Lang {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Lang::from_code(&String::deserialize(d)?))
    }
}

/// Names in their own language for the supported Chinese locales.
const NATIVE: &[(&str, &str)] = &[
    ("zh-Hans", "简体中文"),
    ("zh-Hant", "繁體中文"),
];

/// Picks the translation for a BCP-47 language tag ("en-US", "zh-TW", "zh-CN").
/// Unsupported languages fall back to English.
fn match_tag(tag: &str) -> Lang {
    let tag = tag.trim();
    let lower = tag.to_ascii_lowercase();
    let lang = lower.split('-').next().unwrap_or("");
    if lang == "en" {
        return Lang::En;
    }
    let pick = |code: &str| LOCALES.iter().position(|l| l.0.eq_ignore_ascii_case(code)).map(|i| Lang::Other(i as u16));
    if let Some(l) = pick(tag) {
        return l;
    }
    if lang == "zh" {
        let code = if ["-tw", "-hk", "-mo", "-hant"].iter().any(|s| lower.contains(s)) {
            "zh-Hant"
        } else {
            "zh-Hans"
        };
        if let Some(l) = pick(code) {
            return l;
        }
    }
    Lang::En
}

/// The language named by `LANG` (for a build without a system UI-language API).
fn env_language_tag() -> Option<String> {
    let raw = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|v| std::env::var(v).ok())?;
    let tag = raw.split('.').next().unwrap_or(&raw).replace('_', "-");
    (!tag.is_empty() && tag != "C" && tag != "POSIX").then_some(tag)
}

/// The system UI language's best translation (English when there is none).
fn system_lang() -> Lang {
    {
        if let Some(tag) = rf_mac::encoding::preferred_language_tag() {
            return match_tag(&tag);
        }
    }
    if let Some(tag) = env_language_tag() {
        return match_tag(&tag);
    }
    Lang::En
}

// 1 = En, 2 + i = LOCALES[i] (resolved; never System).
static ACTIVE: AtomicU16 = AtomicU16::new(1);

#[cfg(test)]
thread_local! {
    static TEST_ACTIVE: std::cell::Cell<Option<u16>> = const { std::cell::Cell::new(None) };
}

/// Sets the UI language (resolving `System`) and the number-format words in rf-core.
pub fn set(lang: Lang) {
    let l = lang.resolve();
    log::info!("ui language: {l:?} (setting: {lang:?})");
    let code = match l {
        Lang::System | Lang::En => 1,
        Lang::Other(i) => 2 + i,
    };
    #[cfg(test)]
    TEST_ACTIVE.set(Some(code));
    #[cfg(not(test))]
    ACTIVE.store(code, Ordering::Relaxed);
    rf_core::format::set_english(true);
    rf_mac::localized::set_label_translator(td);
}

/// The active (resolved) language.
pub fn active() -> Lang {
    #[cfg(test)]
    let code = TEST_ACTIVE.get().unwrap_or_else(|| ACTIVE.load(Ordering::Relaxed));
    #[cfg(not(test))]
    let code = ACTIVE.load(Ordering::Relaxed);
    match code {
        1 => Lang::En,
        n if n >= 2 => Lang::Other(n - 2),
        _ => Lang::En,
    }
}

static EN: LazyLock<HashMap<&'static str, &'static str>> =
    LazyLock::new(|| crate::i18n_en::EN.iter().map(|&(key, text)| {
        let value = if text.contains("{shortcut}") { crate::shortcuts::localized(key_id(key), text.to_owned()) } else { text };
        (key, value)
    }).collect());

/// Parsed locale files, each on first use. Texts are leaked once (a few hundred per language).
static TABLES: LazyLock<Vec<OnceLock<HashMap<u32, &'static str>>>> = LazyLock::new(|| LOCALES.iter().map(|_| OnceLock::new()).collect());

fn table(i: u16) -> Option<&'static HashMap<u32, &'static str>> {
    let cell = TABLES.get(i as usize)?;
    Some(cell.get_or_init(|| {
        let raw: HashMap<String, String> = serde_json::from_str(LOCALES[i as usize].1).unwrap_or_else(|e| {
            log::warn!("i18n: {} unreadable: {e}", LOCALES[i as usize].0);
            HashMap::new()
        });
        raw.into_iter()
            .filter_map(|(k, v)| {
                let id = u32::from_str_radix(&k, 16).ok()?;
                Some((id, crate::shortcuts::localized(id, v)))
            })
            .collect()
    }))
}

/// The id of a key: FNV-1a 32 over its UTF-8 bytes (same as the tools in scripts/).
pub fn key_id(key: &str) -> u32 {
    key.bytes().fold(0x811C_9DC5u32, |h, b| (h ^ b as u32).wrapping_mul(0x0100_0193))
}

/// Looks `key` up in the active language, falling back to English.
fn lookup(key: &str) -> Option<&'static str> {
    match active() {
        Lang::En | Lang::System => EN.get(key).copied(),
        Lang::Other(i) => table(i).and_then(|t| t.get(&key_id(key)).copied()).or_else(|| EN.get(key).copied()),
    }
}

/// Translates a key literal. Missing entries fall back to English, then to the key text.
pub fn t(key: &'static str) -> &'static str {
    match lookup(key) {
        Some(s) => s,
        None => {
            log::debug!("i18n: missing text for {key:?}");
            key
        }
    }
}

/// Inline pair for words that need distinct English/Chinese translations.
pub fn tx(_tr: &'static str, en: &'static str) -> &'static str {
    match active() {
        Lang::En | Lang::System => en,
        Lang::Other(i) => table(i).and_then(|t| t.get(&key_id(&format!("en:{en}"))).copied()).unwrap_or(en),
    }
}

/// A text that ends with a code in brackets, "<text> (kod <number>)": the text and the number.
fn coded(s: &str) -> Option<(&str, &str)> {
    let (head, code) = s.strip_suffix(')')?.rsplit_once(" (kod ")?;
    (!head.is_empty() && !code.is_empty() && code.chars().all(|c| c.is_ascii_digit() || c == '-')).then_some((head, code))
}

/// Translates a dynamic string that may be a known key (error messages, group labels, tags).
pub fn td(s: &str) -> String {
    if let Some(t) = lookup(s) {
        return t.to_string();
    }
    if let Some((head, code)) = coded(s) {
        return format!("{} ({} {code})", lookup(head).unwrap_or(head), lookup("kod").unwrap_or("code"));
    }
    if let Some((head, rest)) = s.split_once(": ") {
        if let Some(t) = lookup(head) {
            return format!("{t}: {rest}");
        }
    }
    s.to_string()
}

/// A counted / templated text of a Chinese locale ("@items_one"...).
fn template(key: &str) -> Option<&'static str> {
    match active() {
        Lang::Other(i) => table(i).and_then(|t| t.get(&key_id(key)).copied()),
        _ => None,
    }
}

/// Percentage in the UI language's order.
pub fn pct(v: f32) -> String {
    let v = format!("{v:.0}");
    template("@percent").unwrap_or("{v}%").replace("{v}", &v)
}

fn counted(n: usize, one: &str, other: &str, en_one: &str, en_other: &str) -> String {
    let fallback = if n == 1 { en_one } else { en_other };
    template(if n == 1 { one } else { other }).unwrap_or(fallback).replace("{n}", &n.to_string())
}

/// "1 item" / "5 items" (and localized equivalents).
pub fn items(n: usize) -> String {
    counted(n, "@items_one", "@items_other", "{n} item", "{n} items")
}

/// "3 items selected" (and localized equivalents).
pub fn items_selected(n: usize) -> String {
    counted(n, "@selected_one", "@selected_other", "{n} item selected", "{n} items selected")
}

#[macro_export]
macro_rules! t {
    ($s:literal) => {
        $crate::i18n::t($s)
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn en_keys_unique_and_nonempty() {
        let mut seen = std::collections::HashSet::new();
        for (tr, en) in crate::i18n_en::EN {
            assert!(seen.insert(*tr), "duplicate key {tr:?}");
            assert!(!en.is_empty(), "empty English for {tr:?}");
        }
        assert_eq!(EN.len(), crate::i18n_en::EN.len());
    }

    #[test]
    fn ids_match_the_tools() {
        assert_eq!(format!("{:08x}", key_id("Aranacak metin")), "29b4f21c");
    }

    #[test]
    fn only_en_zh_hans_zh_hant_are_supported() {
        assert_eq!(Lang::from_code("en"), Lang::En);
        assert_eq!(Lang::from_code("system"), Lang::System);
        assert_eq!(Lang::from_code("tr"), Lang::System);
        assert_eq!(Lang::from_code("xx-YY"), Lang::System);
        assert_eq!(match_tag("en-US"), Lang::En);
        assert_eq!(match_tag("en-GB"), Lang::En);
        assert_eq!(match_tag("tr-TR"), Lang::En);
        assert_eq!(match_tag("xx-YY"), Lang::En);
        let all = Lang::all();
        assert_eq!(all.len(), 3);
        for l in all {
            assert_eq!(Lang::from_code(l.code()), l);
            assert!(!l.native_name().is_empty());
        }
        if let Some(i) = LOCALES.iter().position(|l| l.0 == "zh-Hans") {
            assert_eq!(match_tag("zh-CN"), Lang::Other(i as u16));
        }
        if let Some(i) = LOCALES.iter().position(|l| l.0 == "zh-Hant") {
            assert_eq!(match_tag("zh-TW"), Lang::Other(i as u16));
        }
    }

    #[test]
    fn english_and_chinese_locales_translate() {
        set(Lang::En);
        assert_eq!(t("Yeni klasör"), "New folder");
        assert_eq!(items(1), "1 item");
        assert_eq!(items(3), "3 items");
        assert_eq!(items_selected(2), "2 items selected");
        assert_eq!(pct(53.), "53%");
        assert_eq!(td("Klasör bulunamadı: C:/x"), "Folder not found: C:/x");
        assert_eq!(td("Listeleme hatası (kod 87)"), "Listing error (code 87)");
        assert_eq!(td("Listeleme hatası (kod -5)"), "Listing error (code -5)");
        assert_eq!(td("bilinmeyen bir metin (kod 3)"), "bilinmeyen bir metin (code 3)");
        assert_eq!(td("rapor (kod yok).txt"), "rapor (kod yok).txt");
        assert_eq!(coded("Listeleme hatası (kod 87)"), Some(("Listeleme hatası", "87")));
        assert_eq!(coded("(kod 87)"), None);
        assert_eq!(coded("Listeleme hatası (kod )"), None);
        assert_eq!(rf_core::format::size(1536), "1.50 KB");
        for i in 0..LOCALES.len() as u16 {
            set(Lang::Other(i));
            assert!(!table(i).unwrap().is_empty(), "{} is empty or unreadable", LOCALES[i as usize].0);
            assert!(!t("Yeni klasör").is_empty());
            assert!(items(5).contains('5'));
        }
    }
}

/// Displays today's modification times using the local calendar and UI language.
pub fn modified_time(ms: i64) -> String {
    use chrono::{Local, TimeZone};

    if ms > 0
        && let Some(date) = Local.timestamp_millis_opt(ms).single()
        && date.date_naive() == Local::now().date_naive()
    {
        return format!("{} {}", t("Bugün"), date.format("%H:%M"));
    }
    rf_core::format::datetime(ms)
}
