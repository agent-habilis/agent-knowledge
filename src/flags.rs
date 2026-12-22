//! What a reader must know about a concept before it trusts it.

use std::fmt;

use okf_core::{DateTime, Freshness, Frontmatter, TrustTier};

/// The trust and lifecycle flags of a concept.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Flags {
    pub deprecated: bool,
    /// The `superseded_by` value as written; only for a deprecated concept.
    pub superseded_by: Option<String>,
    pub draft: bool,
    /// Past `stale_after`, or a `stale_after` that does not parse.
    pub stale: bool,
    pub trust: TrustTier,
}

impl Flags {
    /// The flags of `frontmatter` at the instant `now`.
    pub fn of(frontmatter: &Frontmatter, now: DateTime) -> Self {
        let status = frontmatter.status();
        let deprecated = status.is_deprecated();
        Self {
            deprecated,
            superseded_by: frontmatter.superseded_by().filter(|_| deprecated).map(|value| value.into_owned()),
            draft: status == okf_core::Status::Draft,
            stale: matches!(frontmatter.freshness_at(now), Freshness::Stale | Freshness::Malformed),
            trust: frontmatter.trust_tier(),
        }
    }
}

/// One line, such as `deprecated (superseded by /a.md), stale, unverified`.
impl fmt::Display for Flags {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.deprecated {
            f.write_str("deprecated")?;
            if let Some(by) = &self.superseded_by {
                write!(f, " (superseded by {by})")?;
            }
            f.write_str(", ")?;
        }
        if self.draft {
            f.write_str("draft, ")?;
        }
        if self.stale {
            f.write_str("stale, ")?;
        }
        f.write_str(self.trust.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flags(yaml: &str) -> Flags {
        let now = DateTime::parse("2026-12-22T00:00:00Z").unwrap();
        Flags::of(&Frontmatter::parse(yaml).unwrap(), now)
    }

    #[test]
    fn reads_the_lifecycle_and_trust() {
        assert_eq!(flags("type: Note\n").to_string(), "unverified");
        assert_eq!(
            flags("type: Note\nstatus: deprecated\nsuperseded_by: /b.md\nstale_after: \"2026-01-01\"\n").to_string(),
            "deprecated (superseded by /b.md), stale, unverified"
        );
        assert!(flags("type: Note\nstatus: draft\nsuperseded_by: /b.md\n").superseded_by.is_none());
        assert!(flags("type: Note\nstale_after: soon\n").stale, "a malformed date is never fresh");
        let verified = "type: Note\nverified: { by: \"human:a\", at: \"2026-01-01T00:00:00Z\" }\n";
        assert_eq!(flags(verified).trust, TrustTier::HumanReviewed);
    }
}
