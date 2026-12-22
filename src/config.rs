//! `.agent-knowledge.toml`: the file that makes a folder a knowledge base.

use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::text;

/// The name of the config file in a base folder.
pub const CONFIG_FILE: &str = ".agent-knowledge.toml";
/// The content folder when the config does not name one.
pub const DEFAULT_CONTENT: &str = "knowledge";
const VERSION: u32 = 1;

/// The parsed config. An unknown version or key is an error.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub version: u32,
    /// The content folder, relative to the base folder.
    #[serde(default = "default_content")]
    pub path: PathBuf,
}

fn default_content() -> PathBuf {
    PathBuf::from(DEFAULT_CONTENT)
}

impl Config {
    /// Parse the text of a config file, and check the version and the `path` rules that need no disk.
    pub fn parse(text: &str) -> Result<Self> {
        let config: Self = toml::from_str(text).context("the config is not valid")?;
        if config.version != VERSION {
            bail!("unknown config version {}: this build reads version {VERSION}", config.version);
        }
        check_content_path(&config.path)?;
        Ok(config)
    }

    /// Read and parse the config of the base folder `root`.
    pub fn load(root: &Path) -> Result<Self> {
        let file = root.join(CONFIG_FILE);
        let text = std::fs::read_to_string(&file).with_context(|| format!("cannot read {}", file.display()))?;
        Self::parse(&text).with_context(|| format!("bad config {}", file.display()))
    }

    /// The text of the config file.
    pub fn to_toml(&self) -> String {
        let path = toml::Value::String(self.path.to_string_lossy().into_owned());
        format!("version = {}\npath = {path}\n", self.version)
    }

    /// A config of the current version with the content folder `path`.
    pub fn new(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        check_content_path(&path)?;
        Ok(Self { version: VERSION, path })
    }
}

/// A content path is relative, has no `..`, is not `.`, and has no backtick or control character. [`crate::base::Base::open`] checks that it stays
/// inside the base after symlinks resolve.
fn check_content_path(path: &Path) -> Result<()> {
    // The config is UTF-8 text, so it cannot name such a folder.
    if path.to_str().is_none() {
        bail!("the path {} is not UTF-8", path.display());
    }
    // `init` puts the path in a code span in `AGENTS.md`, which agents obey: it must not end that span.
    let breaks_out = |c: char| c == '`' || c.is_control() || matches!(c, '\u{2028}' | '\u{2029}');
    if path.to_str().is_some_and(|text| text.contains(breaks_out)) {
        bail!("the path {} has a backtick or a control character: rename the folder", text::path(path));
    }
    let mut names = 0;
    for part in path.components() {
        match part {
            Component::Normal(_) => names += 1,
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!("the path {} must be relative, with no `..`", path.display())
            }
        }
    }
    if names == 0 {
        bail!("the path {:?} must name a folder below the base", path.display().to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_round_trips() {
        let config = Config::parse("version = 1\n").unwrap();
        assert_eq!(config.path, Path::new(DEFAULT_CONTENT));
        assert_eq!(Config::parse(&config.to_toml()).unwrap(), config);
    }

    #[test]
    fn refuses_unknown_and_unsafe_values() {
        for bad in [
            "",
            "version = 2\n",
            "version = 1\nextra = 1\n",
            "version = 1\npath = \".\"\n",
            "version = 1\npath = \"\"\n",
            "version = 1\npath = \"../x\"\n",
            "version = 1\npath = \"a/../..\"\n",
            "version = 1\npath = \"/tmp/x\"\n",
        ] {
            assert!(Config::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn refuses_a_path_that_would_break_out_of_markdown() {
        for path in ["a`b", "a\nb", "a\rb", "a\tb", "a\u{1b}b", "a\u{2028}b", "docs/`/kb"] {
            let error = format!("{:#}", Config::new(path).unwrap_err());
            assert!(error.contains("backtick or a control character"), "{path:?}: {error}");
            assert!(!error.chars().any(char::is_control), "{error:?}");
            let text = format!("version = 1\npath = {}\n", toml::Value::String(path.into()));
            assert!(Config::parse(&text).is_err(), "{path:?}");
        }
    }

    #[test]
    fn refuses_a_path_that_is_not_utf8() {
        use std::os::unix::ffi::OsStrExt as _;
        let path = std::ffi::OsStr::from_bytes(b"kb\xff");
        assert!(Config::new(path).is_err());
    }
}
