//! The `--password` flag of `share` and `mount`, in the shape of the flag of `agent-gossip`.

use anyhow::{Result, bail};
use clap::builder::{StringValueParser, TypedValueParser};
use habilis_network::protocol::Password;

/// The `default_missing_value` of a bare `--password`. A shell cannot put a NUL in an argument, so no inline password
/// is equal to it, and an explicit empty `--password=` stays an "empty password" error.
pub const BARE: &str = "\0";

/// A `--password` that is on the command line: bare, or with an inline value. An absent flag is `None` at the field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PasswordFlag {
    /// `--password` with no value. The CLI has no terminal to prompt on, so [`resolve_password`] refuses it.
    Bare,
    /// `--password=<pw>`. The value can be empty, which [`resolve_password`] refuses.
    Inline(String),
}

fn parse_password_flag(text: String) -> PasswordFlag {
    if text == BARE { PasswordFlag::Bare } else { PasswordFlag::Inline(text) }
}

pub fn password_flag_parser() -> impl TypedValueParser<Value = PasswordFlag> {
    StringValueParser::new().map(parse_password_flag)
}

/// The password that the flag gives, or `None` for an absent flag.
///
/// # Errors
/// A bare `--password`, or a value that is empty or only whitespace.
pub fn resolve_password(flag: Option<PasswordFlag>) -> Result<Option<Password>> {
    match flag {
        None => Ok(None),
        Some(PasswordFlag::Bare) => bail!("--password needs an inline value: --password=<pw>"),
        Some(PasswordFlag::Inline(value)) if value.trim().is_empty() => bail!("password must not be empty"),
        Some(PasswordFlag::Inline(value)) => Ok(Some(Password::new(value))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_absent_flag_is_no_password() {
        assert!(resolve_password(None).unwrap().is_none());
    }

    #[test]
    fn an_inline_value_is_the_password() {
        let password = resolve_password(Some(PasswordFlag::Inline("hunter2".to_owned()))).unwrap().unwrap();
        assert_eq!(password.as_str(), "hunter2");
    }

    #[test]
    fn an_empty_or_blank_value_is_refused() {
        for value in ["", "   "] {
            let error = resolve_password(Some(PasswordFlag::Inline(value.to_owned()))).unwrap_err();
            assert_eq!(error.to_string(), "password must not be empty");
        }
    }

    #[test]
    fn a_bare_flag_is_refused_with_the_inline_form() {
        let error = resolve_password(Some(PasswordFlag::Bare)).unwrap_err();
        assert!(error.to_string().contains("--password=<pw>"), "{error}");
    }

    #[test]
    fn the_bare_sentinel_parses_to_bare() {
        assert_eq!(parse_password_flag(BARE.to_owned()), PasswordFlag::Bare);
        assert_eq!(parse_password_flag("hunter2".to_owned()), PasswordFlag::Inline("hunter2".to_owned()));
    }
}
