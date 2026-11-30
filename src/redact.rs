//! Keeping credentials out of everything wheelsdown prints or persists.

const HIDDEN: &str = "***";
/// Shorter `env.pass` values are not replaced: they would mangle ordinary text.
const MIN_SECRET: usize = 4;

/// Replaces the user information of every `scheme://user[:password]@host` in `text`.
pub fn urls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let (before, after) = rest.split_at(at + 3);
        out.push_str(before);
        let authority_end = after
            .find(|c: char| c == '/' || c.is_whitespace() || c == '\'' || c == '"' || c == '`')
            .unwrap_or(after.len());
        let authority = &after[..authority_end];
        match authority.rfind('@') {
            Some(user_end) => {
                out.push_str(HIDDEN);
                out.push_str(&authority[user_end..]);
            }
            None => out.push_str(authority),
        }
        rest = &after[authority_end..];
    }
    out.push_str(rest);
    out
}

/// [`urls`], then every listed secret value replaced.
pub fn text(text: &str, secrets: &[&str]) -> String {
    let mut out = urls(text);
    for secret in secrets {
        if secret.len() >= MIN_SECRET {
            out = out.replace(secret, HIDDEN);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hides_url_credentials_and_secrets() {
        assert_eq!(
            urls("cannot read https://bot:tok3n@example.com/r.git: no"),
            "cannot read https://***@example.com/r.git: no"
        );
        assert_eq!(
            urls("ssh://git@host:22/r and ../origin.git"),
            "ssh://***@host:22/r and ../origin.git"
        );
        assert_eq!(
            urls("plain https://example.com/x"),
            "plain https://example.com/x"
        );
        assert_eq!(
            text("token=abcd1234 ok", &["abcd1234", "x"]),
            "token=*** ok"
        );
    }
}
