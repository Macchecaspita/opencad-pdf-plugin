//! Interface language: Italian, English, Spanish, French, German and
//! Portuguese, following Open CAD Studio's setting; English otherwise.
//!
//! The host does not pass its UI language to plugins, so it is read from the
//! host's own settings file, `<config>/OpenCADStudio/settings.json`, key
//! `settings.language` (`"it-IT"`, `"en-US"`, … or `"system"`). With
//! `"system"` (or no file) the operating system's locale decides. Any
//! other language gets English.
//!
//! `PT_LANG <code>|AUTO` (`it`, `en`, `es`, `fr`, `de`, `pt`) overrides the choice; the override is kept in
//! `<config>/OpenCADStudio/pdftools-lang.txt`. The ribbon is built once
//! when the plugin loads, so its labels follow a change after a restart;
//! messages and prompts follow it at once.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};

/// Pick the form for the current language: `tr!(it, en)`.
/// Both forms are expressions, so `format!` works in each and only the
/// chosen one is evaluated. The other four languages come from
/// `i18n/<code>.json` at build time (see the `tr_macro` crate); a sentence
/// (or a literal) not translated there stays in English.
#[macro_export]
macro_rules! tr {
    ($($t:tt)*) => {
        $crate::i18n::tr_impl!($($t)*)
    };
}

#[doc(hidden)]
pub use tr_macro::tr_impl;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    It,
    En,
    Es,
    Fr,
    De,
    Pt,
}

pub const ALL: [Lang; 6] = [Lang::It, Lang::En, Lang::Es, Lang::Fr, Lang::De, Lang::Pt];

impl Lang {
    /// Code, as typed after `PT_LANG` and kept in the override file.
    pub fn code(self) -> &'static str {
        match self {
            Lang::It => "it",
            Lang::En => "en",
            Lang::Es => "es",
            Lang::Fr => "fr",
            Lang::De => "de",
            Lang::Pt => "pt",
        }
    }

    /// The language's own name.
    pub fn name(self) -> &'static str {
        match self {
            Lang::It => "italiano",
            Lang::En => "English",
            Lang::Es => "español",
            Lang::Fr => "français",
            Lang::De => "Deutsch",
            Lang::Pt => "português",
        }
    }

    fn id(self) -> u8 {
        ALL.iter().position(|&l| l == self).unwrap() as u8 + 1
    }

    /// From a tag such as `"it"`, `"pt-BR"`, `"fr_CH.UTF-8"`.
    pub fn from_tag(tag: &str) -> Option<Lang> {
        let t = tag.trim().to_ascii_lowercase().replace('_', "-");
        let lang = t.split(['-', '.', '@']).next().unwrap_or("");
        ALL.into_iter().find(|l| l.code() == lang)
    }
}

/// The user's explicit choice from `PT_LANG`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Auto,
    Fixed(Lang),
}

const UNSET: u8 = 0;

/// Resolved language, cached until [`refresh`].
static CURRENT: AtomicU8 = AtomicU8::new(UNSET);

/// Whether messages should be in Italian.
pub fn italian() -> bool {
    current() == Lang::It
}

/// Whether numbers are written with a decimal comma (as is usual in the
/// language) rather than a point.
pub fn decimal_comma() -> bool {
    current() != Lang::En
}

pub fn current() -> Lang {
    let v = CURRENT.load(Ordering::Relaxed);
    match ALL.get((v as usize).wrapping_sub(1)) {
        Some(&l) => l,
        None => {
            let l = resolve();
            store(l);
            l
        }
    }
}

/// Re-read the settings (called before each command, so a language changed
/// in the CAD is picked up without restarting).
pub fn refresh() {
    store(resolve());
}

/// Use this language until the next [`refresh`] (tests).
#[doc(hidden)]
pub fn force(l: Lang) {
    store(l);
}

fn store(l: Lang) {
    CURRENT.store(l.id(), Ordering::Relaxed);
}

/// The current choice and the language it leads to.
pub fn status() -> (Choice, Lang) {
    (read_choice(), current())
}

/// Save a `PT_LANG` choice and apply it.
pub fn set_choice(c: Choice) -> std::io::Result<()> {
    let path = choice_path().ok_or_else(|| std::io::Error::other("config folder not found"))?;
    match c {
        Choice::Auto => match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        },
        Choice::Fixed(l) => {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(&path, format!("{}\n", l.code()))?;
        }
    }
    refresh();
    Ok(())
}

fn resolve() -> Lang {
    match read_choice() {
        Choice::Fixed(l) => l,
        Choice::Auto => {
            let tag = host_language().filter(|t| !t.eq_ignore_ascii_case("system")).or_else(os_locale);
            tag.and_then(|t| Lang::from_tag(&t)).unwrap_or(Lang::En)
        }
    }
}

/// `"it"`, `"it-IT"`, `"it_CH.UTF-8"`, … — but not `"ita"`-less strings.
pub fn is_italian_tag(tag: &str) -> bool {
    Lang::from_tag(tag) == Some(Lang::It)
}

/// Open CAD Studio's per-user config folder (same rules as the host).
pub(crate) fn config_dir() -> Option<PathBuf> {
    // Unset and empty variables are treated alike.
    let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty());
    let base: PathBuf = if cfg!(target_os = "windows") {
        var("APPDATA").map(PathBuf::from)?
    } else if cfg!(target_os = "macos") {
        let mut p = PathBuf::from(var("HOME")?);
        p.push("Library");
        p.push("Application Support");
        p
    } else if let Some(d) = var("XDG_CONFIG_HOME") {
        PathBuf::from(d)
    } else {
        let mut p = PathBuf::from(var("HOME")?);
        p.push(".config");
        p
    };
    Some(base.join("OpenCADStudio"))
}

fn choice_path() -> Option<PathBuf> {
    Some(config_dir()?.join("pdftools-lang.txt"))
}

fn read_choice() -> Choice {
    let Some(p) = choice_path() else { return Choice::Auto };
    match std::fs::read_to_string(p) {
        Ok(s) => parse_choice(&s).unwrap_or(Choice::Auto),
        Err(_) => Choice::Auto,
    }
}

pub fn parse_choice(s: &str) -> Option<Choice> {
    let l = match s.trim().to_lowercase().as_str() {
        "auto" | "" => return Some(Choice::Auto),
        "it" | "ita" | "italiano" | "italian" => Lang::It,
        "en" | "eng" | "english" | "inglese" => Lang::En,
        "es" | "spa" | "español" | "espanol" | "spanish" | "spagnolo" => Lang::Es,
        "fr" | "fra" | "français" | "francais" | "french" | "francese" => Lang::Fr,
        "pt" | "por" | "português" | "portugues" | "portuguese" | "portoghese" => Lang::Pt,
        "de" | "deu" | "deutsch" | "german" | "tedesco" => Lang::De,
        other => return Lang::from_tag(other).map(Choice::Fixed),
    };
    Some(Choice::Fixed(l))
}

/// `settings.language` from the host's settings.json.
fn host_language() -> Option<String> {
    let text = std::fs::read_to_string(config_dir()?.join("settings.json")).ok()?;
    language_from_settings(&text)
}

pub fn language_from_settings(json: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    v.get("settings")?.get("language")?.as_str().map(str::to_string)
}

/// The operating system's UI locale, e.g. `"it-IT"`.
fn os_locale() -> Option<String> {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetUserDefaultLocaleName(name: *mut u16, len: i32) -> i32;
        }
        let mut buf = [0u16; 85];
        // SAFETY: the buffer is valid for 85 UTF-16 units, the documented maximum.
        let n = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
        if n > 1 {
            return Some(String::from_utf16_lossy(&buf[..(n as usize - 1)]));
        }
        None
    }
    #[cfg(not(windows))]
    {
        ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .filter_map(|k| std::env::var(k).ok())
            .find(|v| !v.is_empty() && v != "C" && v != "POSIX")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn italian_tags() {
        for t in ["it", "it-IT", "it_CH.UTF-8", "IT-it"] {
            assert!(is_italian_tag(t), "{t}");
        }
        for t in ["en-US", "de-DE", "system", "", "iterate"] {
            assert!(!is_italian_tag(t), "{t}");
        }
        assert_eq!(Lang::from_tag("pt-BR"), Some(Lang::Pt));
        assert_eq!(Lang::from_tag("fr-CA"), Some(Lang::Fr));
        assert_eq!(Lang::from_tag("es-419"), Some(Lang::Es));
        assert_eq!(Lang::from_tag("de-DE"), Some(Lang::De));
        assert_eq!(Lang::from_tag("ru-RU"), None);
        assert_eq!(Lang::from_tag("xx-YY"), None);
        for l in ALL {
            assert_eq!(ALL[l.id() as usize - 1], l);
        }
    }

    #[test]
    fn reads_host_settings() {
        let j = r#"{"settings":{"osmode":4,"language":"it-IT","spell":{"language":"en-US"}},"theme":{}}"#;
        assert_eq!(language_from_settings(j).as_deref(), Some("it-IT"));
        assert_eq!(language_from_settings(r#"{"settings":{"language":"system"}}"#).as_deref(), Some("system"));
        assert_eq!(language_from_settings(r#"{"settings":{}}"#), None);
        assert_eq!(language_from_settings("not json"), None);
    }

    #[test]
    fn choices() {
        assert_eq!(parse_choice("it"), Some(Choice::Fixed(Lang::It)));
        assert_eq!(parse_choice(" English\n"), Some(Choice::Fixed(Lang::En)));
        assert_eq!(parse_choice("DE"), Some(Choice::Fixed(Lang::De)));
        assert_eq!(parse_choice("Português"), Some(Choice::Fixed(Lang::Pt)));
        assert_eq!(parse_choice("auto"), Some(Choice::Auto));
        assert_eq!(parse_choice("klingon"), None);
    }
}
