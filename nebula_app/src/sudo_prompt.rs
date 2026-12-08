//! Recognise a `sudo` password prompt on the terminal's cursor line.
//!
//! Used by SSH panes to offer the host's saved password when the remote shell
//! asks for it again through `sudo`. The prompt texts follow the localized
//! catalogs shipped by sudo and sudo-rs; the list mirrors the set Tabby's
//! `tabby-auto-sudo-password` plugin recognises (MIT licensed), reimplemented
//! here without a regex engine.
//!
//! Only the text *before the cursor* is inspected: a prompt is live only while
//! the cursor still sits right after it, so an old prompt in scrollback or one
//! echoed by `history`/`cat` never matches.

/// Prefix/suffix pairs around the user name, compared case-insensitively after
/// the `[sudo] ` marker and the trailing colon have been removed.
const TEMPLATES: &[(&str, &str)] = &[
    ("password for ", ""),      // English
    ("passwort für ", ""),      // German
    ("mot de passe de ", ""),   // French ("… de user :")
    ("contraseña para ", ""),   // Spanish
    ("senha para ", ""),        // Portuguese
    ("password di ", ""),       // Italian
    ("пароль для ", ""),        // Russian
    ("пароль до ", ""),         // Ukrainian
    ("hasło użytkownika ", ""), // Polish
    ("heslo pro ", ""),         // Czech
    ("lösenord för ", ""),      // Swedish
    ("adgangskode for ", ""),   // Danish
    ("kata sandi untuk ", ""),  // Indonesian
    ("lozinka za ", ""),        // Croatian
    ("", " 的密码"),            // Simplified Chinese
    ("", " 的密碼"),            // Traditional Chinese
    ("", " のパスワード"),      // Japanese
    ("", " 암호"),              // Korean
    ("", " için parola"),       // Turkish
];

/// Longest prompt worth inspecting; anything longer is ordinary output.
const MAX_PROMPT_CHARS: usize = 512;

/// Result of a successful match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SudoPrompt {
    /// Classic sudo names the account whose password it wants.
    ForUser(String),
    /// sudo-rs (`[sudo: authenticate] Password:`) does not name the account.
    Unnamed,
}

impl SudoPrompt {
    /// Whether a password saved for `login_user` answers this prompt. Unnamed
    /// prompts ask for the invoking user's password, i.e. the SSH login user.
    pub fn accepts_login_user(&self, login_user: &str) -> bool {
        match self {
            Self::ForUser(user) => user == login_user,
            Self::Unnamed => true,
        }
    }
}

/// Match the text between the start of the cursor line and the cursor.
pub fn match_prompt(before_cursor: &str) -> Option<SudoPrompt> {
    let line = before_cursor.trim();
    if line.chars().count() > MAX_PROMPT_CHARS {
        return None;
    }
    // Some shells keep a prefix (e.g. a right-aligned status) on the line; the
    // sudo marker must still begin the prompt text itself.
    let start = line.find("[sudo")?;
    let prompt = &line[start..];
    let body = prompt.strip_suffix(':').or_else(|| prompt.strip_suffix('：'))?.trim_end();

    if let Some(rest) = body.strip_prefix("[sudo: authenticate]") {
        return (!rest.trim().is_empty()).then_some(SudoPrompt::Unnamed);
    }
    let rest = body.strip_prefix("[sudo]")?.trim_start();
    let lower = rest.to_lowercase();
    for (prefix, suffix) in TEMPLATES {
        // `to_lowercase` can change byte lengths for some scripts; work on the
        // lowered text for both matching and extraction so offsets agree.
        let Some(user) = lower.strip_prefix(prefix).and_then(|tail| tail.strip_suffix(suffix))
        else {
            continue;
        };
        let user = user.trim();
        if user.is_empty() || user.chars().any(|c| c.is_whitespace() || c.is_control() || c == ':')
        {
            continue;
        }
        // Recover the original casing of the user name from the source text.
        let original = original_user(rest, prefix, suffix).unwrap_or(user);
        return Some(SudoPrompt::ForUser(original.to_owned()));
    }
    None
}

fn original_user<'a>(rest: &'a str, prefix: &str, suffix: &str) -> Option<&'a str> {
    let skip = prefix.chars().count();
    let keep = rest.chars().count().checked_sub(skip + suffix.chars().count())?;
    let start = rest.char_indices().nth(skip).map_or(rest.len(), |(index, _)| index);
    let tail = &rest[start..];
    let end = tail.char_indices().nth(keep).map_or(tail.len(), |(index, _)| index);
    Some(tail[..end].trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(name: &str) -> Option<SudoPrompt> {
        Some(SudoPrompt::ForUser(name.to_owned()))
    }

    #[test]
    fn matches_localized_sudo_prompts() {
        assert_eq!(match_prompt("[sudo] password for alice: "), user("alice"));
        assert_eq!(match_prompt("[sudo] Password for Alice:"), user("Alice"));
        assert_eq!(match_prompt("[sudo] Passwort für bob: "), user("bob"));
        assert_eq!(match_prompt("[sudo] Mot de passe de carol : "), user("carol"));
        assert_eq!(match_prompt("[sudo] пароль для dmitry: "), user("dmitry"));
        assert_eq!(match_prompt("[sudo] пароль до olena: "), user("olena"));
        assert_eq!(match_prompt("[sudo] root 的密码："), user("root"));
        assert_eq!(match_prompt("[sudo] taro のパスワード: "), user("taro"));
        assert_eq!(match_prompt("[sudo] ali için parola: "), user("ali"));
    }

    #[test]
    fn matches_sudo_rs_without_user_name() {
        assert_eq!(match_prompt("[sudo: authenticate] Password: "), Some(SudoPrompt::Unnamed));
        assert!(SudoPrompt::Unnamed.accepts_login_user("anyone"));
    }

    #[test]
    fn ignores_text_that_is_not_a_live_prompt() {
        assert_eq!(match_prompt(""), None);
        assert_eq!(match_prompt("user@host:~$ sudo apt update"), None);
        assert_eq!(match_prompt("[sudo] password for alice: typed"), None);
        assert_eq!(match_prompt("Password:"), None);
        assert_eq!(match_prompt("[sudo] password for two words:"), None);
        assert_eq!(match_prompt(&format!("[sudo] password for {}:", "x".repeat(600))), None);
    }

    #[test]
    fn named_prompt_requires_the_login_user() {
        let prompt = match_prompt("[sudo] password for alice:").unwrap();
        assert!(prompt.accepts_login_user("alice"));
        assert!(!prompt.accepts_login_user("root"));
    }
}
