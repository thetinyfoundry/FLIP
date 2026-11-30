use std::sync::RwLock;

pub struct Loc;

impl Loc {
    pub const AUTO: &'static str = "auto";
    pub const ITALIAN: &'static str = "it";
    pub const ENGLISH: &'static str = "en";
}

static PREFERENCE: RwLock<String> = RwLock::new(String::new());
static CURRENT_LANG: RwLock<String> = RwLock::new(String::new());

pub fn normalize_preference(preference: Option<&str>) -> String {
    let raw = preference.unwrap_or("").trim().to_ascii_lowercase();
    if raw == Loc::ITALIAN || raw.starts_with("it-") || raw.starts_with("it_") {
        Loc::ITALIAN.to_string()
    } else if raw == Loc::ENGLISH || raw.starts_with("en-") || raw.starts_with("en_") {
        Loc::ENGLISH.to_string()
    } else {
        Loc::AUTO.to_string()
    }
}

pub fn detect_system_language() -> &'static str {
    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(val) = std::env::var(var) {
            let low = val.trim().to_ascii_lowercase();
            if low.starts_with("it") {
                return Loc::ITALIAN;
            }
            if low.starts_with("en") {
                return Loc::ENGLISH;
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = std::process::Command::new("/usr/bin/defaults")
            .args(["read", "-g", "AppleLanguages"])
            .output()
        {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
                for line in text.lines() {
                    let trimmed = line.trim().trim_matches(|c| c == '"' || c == ',' || c == '(' || c == ')');
                    if trimmed.is_empty() {
                        continue;
                    }
                    if trimmed.starts_with("it") {
                        return Loc::ITALIAN;
                    }
                    return Loc::ENGLISH;
                }
            }
        }
    }
    Loc::ENGLISH
}

pub fn resolve_language(preference: Option<&str>) -> String {
    let norm = normalize_preference(preference);
    if norm == Loc::ITALIAN {
        return Loc::ITALIAN.to_string();
    }
    if norm == Loc::ENGLISH {
        return Loc::ENGLISH.to_string();
    }
    detect_system_language().to_string()
}

pub fn set_preference(preference: Option<&str>) {
    let next_pref = normalize_preference(preference);
    let next_lang = resolve_language(Some(&next_pref));
    if let Ok(mut guard) = PREFERENCE.write() {
        *guard = next_pref;
    }
    if let Ok(mut guard) = CURRENT_LANG.write() {
        *guard = next_lang;
    }
}

pub fn current_preference() -> String {
    if let Ok(guard) = PREFERENCE.read() {
        if !guard.is_empty() {
            return guard.clone();
        }
    }
    Loc::AUTO.to_string()
}

pub fn current_language() -> String {
    if let Ok(guard) = CURRENT_LANG.read() {
        if !guard.is_empty() {
            return guard.clone();
        }
    }
    resolve_language(Some(Loc::AUTO))
}

pub fn is_italian() -> bool {
    current_language() == Loc::ITALIAN
}

pub fn t<'a>(it: &'a str, en: &'a str) -> &'a str {
    if is_italian() {
        it
    } else {
        en
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_and_resolve_language_work() {
        assert_eq!(normalize_preference(Some("IT")), "it");
        assert_eq!(normalize_preference(Some("en-US")), "en");
        assert_eq!(normalize_preference(Some("")), "auto");
        assert_eq!(resolve_language(Some("it")), "it");
        assert_eq!(resolve_language(Some("en")), "en");
    }
}
