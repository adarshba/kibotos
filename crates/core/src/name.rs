use thiserror::Error;

const MAX_LEN: usize = 63;

const RESERVED_OWNERS: &[&str] = &[
    "about",
    "admin",
    "api",
    "assets",
    "explore",
    "favicon.ico",
    "git",
    "healthz",
    "help",
    "issues",
    "login",
    "logout",
    "new",
    "notifications",
    "org",
    "orgs",
    "pulls",
    "readyz",
    "repos",
    "robots.txt",
    "search",
    "settings",
    "signup",
    "static",
    "user",
    "users",
];

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum NameError {
    #[error("name is empty")]
    Empty,
    #[error("name is longer than {MAX_LEN} characters")]
    TooLong,
    #[error("name must start with a lowercase letter or digit")]
    BadStart,
    #[error("name may only contain lowercase letters, digits, '.', '_' and '-'")]
    BadChar,
    #[error("name must not contain '..'")]
    DotDot,
    #[error("name must not end with '{0}'")]
    BadSuffix(&'static str),
    #[error("name '{0}' is reserved")]
    Reserved(String),
}

pub fn validate_owner(name: &str) -> Result<(), NameError> {
    validate(name)?;
    if RESERVED_OWNERS.contains(&name) {
        return Err(NameError::Reserved(name.to_owned()));
    }
    Ok(())
}

pub fn validate_repo(name: &str) -> Result<(), NameError> {
    validate(name)
}

pub fn validate_team(name: &str) -> Result<(), NameError> {
    validate(name)
}

fn validate(name: &str) -> Result<(), NameError> {
    let mut chars = name.chars();
    let first = chars.next().ok_or(NameError::Empty)?;
    if name.len() > MAX_LEN {
        return Err(NameError::TooLong);
    }
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return Err(NameError::BadStart);
    }
    if !chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
    {
        return Err(NameError::BadChar);
    }
    if name.contains("..") {
        return Err(NameError::DotDot);
    }
    if let Some(suffix) = [".git", ".lock"].into_iter().find(|s| name.ends_with(s)) {
        return Err(NameError::BadSuffix(suffix));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_plain_names() {
        for name in [
            "a", "0", "kibotos", "my-repo", "my_repo", "v1.2.3", "a.b-c_d", "9lives",
        ] {
            assert_eq!(validate_repo(name), Ok(()), "{name}");
            assert_eq!(validate_owner(name), Ok(()), "{name}");
        }
    }

    #[test]
    fn accepts_max_length() {
        let name = "a".repeat(MAX_LEN);
        assert_eq!(validate_repo(&name), Ok(()));
    }

    #[test]
    fn rejects_over_max_length() {
        let name = "a".repeat(MAX_LEN + 1);
        assert_eq!(validate_repo(&name), Err(NameError::TooLong));
    }

    #[test]
    fn rejects_empty() {
        assert_eq!(validate_repo(""), Err(NameError::Empty));
    }

    #[test]
    fn rejects_leading_punctuation() {
        for name in [".", ".hidden", "-flag", "_x", "..", "../etc"] {
            assert_eq!(validate_repo(name), Err(NameError::BadStart), "{name}");
        }
    }

    #[test]
    fn rejects_uppercase_and_non_ascii() {
        for name in ["Repo", "rEpo", "é", "ré", "naïve", "ａ"] {
            assert!(
                matches!(
                    validate_repo(name),
                    Err(NameError::BadStart | NameError::BadChar)
                ),
                "{name}"
            );
        }
    }

    #[test]
    fn rejects_path_and_shell_characters() {
        for name in [
            "a/b", "a\\b", "a b", "a\tb", "a\nb", "a\0b", "a;b", "a|b", "a$b", "a`b", "a'b",
            "a\"b", "a*b", "a?b", "a~b", "a:b", "a@b", "a%2fb", "a+b",
        ] {
            assert_eq!(validate_repo(name), Err(NameError::BadChar), "{name:?}");
        }
    }

    #[test]
    fn rejects_double_dot_anywhere() {
        for name in ["a..b", "a..", "a...b"] {
            assert_eq!(validate_repo(name), Err(NameError::DotDot), "{name}");
        }
    }

    #[test]
    fn rejects_git_and_lock_suffixes() {
        assert_eq!(validate_repo("repo.git"), Err(NameError::BadSuffix(".git")));
        assert_eq!(
            validate_repo("repo.lock"),
            Err(NameError::BadSuffix(".lock"))
        );
        assert_eq!(
            validate_owner("team.git"),
            Err(NameError::BadSuffix(".git"))
        );
    }

    #[test]
    fn allows_git_and_lock_elsewhere() {
        for name in [
            "git",
            "lock",
            "git-tools",
            "repo.gitx",
            "lockfile",
            "a.git.b",
        ] {
            assert_eq!(validate_repo(name), Ok(()), "{name}");
        }
    }

    #[test]
    fn owners_cannot_shadow_top_level_routes_but_repos_can() {
        for name in RESERVED_OWNERS {
            assert_eq!(
                validate_owner(name),
                Err(NameError::Reserved((*name).to_owned())),
                "{name}"
            );
            assert_eq!(validate_repo(name), Ok(()), "{name}");
        }
    }

    #[test]
    fn team_names_follow_owner_rules_without_the_reserved_list() {
        for name in ["devs", "admin", "new", "a.b-c_d"] {
            assert_eq!(validate_team(name), Ok(()), "{name}");
        }
        for name in ["", "Devs", "-x", "a..b", "x.git", "a/b"] {
            assert!(validate_team(name).is_err(), "{name:?}");
        }
        assert_eq!(validate_team(&"a".repeat(64)), Err(NameError::TooLong));
    }

    #[test]
    fn reserved_list_holds_only_valid_names() {
        for name in RESERVED_OWNERS {
            assert_eq!(validate(name), Ok(()), "{name}");
        }
    }
}
