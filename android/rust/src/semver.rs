//! SemVer 2.0.0 parser and total ordering with optional release tag prefixes.
//!
//! Accepts strings such as `"1.0.2"`, `"v1.0.2"`, `"android-v1.0.2"`,
//! `"1.0.2-beta.1"`, and `"1.0.2+r2"`.

use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

/// A single dot-separated prerelease identifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreId {
    Numeric(u64),
    AlphaNum(String),
}

impl Ord for PreId {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (PreId::Numeric(a), PreId::Numeric(b)) => a.cmp(b),
            // Per SemVer 2.0.0 §11.4.3: numeric identifiers always have lower precedence
            // than non-numeric identifiers.
            (PreId::Numeric(_), PreId::AlphaNum(_)) => Ordering::Less,
            (PreId::AlphaNum(_), PreId::Numeric(_)) => Ordering::Greater,
            (PreId::AlphaNum(a), PreId::AlphaNum(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PreId {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for PreId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PreId::Numeric(n) => write!(f, "{n}"),
            PreId::AlphaNum(s) => f.write_str(s),
        }
    }
}

/// Parsed Semantic Version 2.0.0 value.
///
/// Equality and ordering implement SemVer 2.0.0 precedence rules: build metadata
/// (`+...`) is preserved in [`SemVer::build`] for display but ignored for precedence.
#[derive(Debug, Clone)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Vec<PreId>,
    pub build: Option<String>,
}

impl SemVer {
    /// Parses a SemVer string with optional leading prefixes (`android-`, `folio-`, `v`, `V`).
    pub fn parse(input: &str) -> Result<Self, String> {
        let mut s = input.trim();
        if s.is_empty() {
            return Err("empty version string".to_string());
        }

        // Strip known release tag prefixes (e.g. `android-v1.0.2`, `folio-android-v1.0.2`, `v1.0.2`).
        loop {
            if let Some(rest) = strip_prefix_ci(s, "folio-") {
                s = rest;
            } else if let Some(rest) = strip_prefix_ci(s, "android-") {
                s = rest;
            } else if let Some(rest) = strip_prefix_ci(s, "release-") {
                s = rest;
            } else {
                break;
            }
        }
        if let Some(rest) = s.strip_prefix('v').or_else(|| s.strip_prefix('V')) {
            s = rest;
        }

        // Split build metadata (`+...`).
        let (before_build, build) = match s.split_once('+') {
            Some((left, right)) => {
                if right.is_empty()
                    || !right
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
                {
                    return Err(format!("invalid build metadata in '{input}'"));
                }
                (left, Some(right.to_string()))
            }
            None => (s, None),
        };

        // Split prerelease (`-...`).
        let (core, pre_str) = match before_build.split_once('-') {
            Some((left, right)) => {
                if right.is_empty() {
                    return Err(format!("empty prerelease in '{input}'"));
                }
                (left, Some(right))
            }
            None => (before_build, None),
        };

        // Parse `major.minor.patch`.
        let mut parts = core.split('.');
        let major_s = parts
            .next()
            .ok_or_else(|| format!("missing major version in '{input}'"))?;
        let minor_s = parts
            .next()
            .ok_or_else(|| format!("missing minor version in '{input}'"))?;
        let patch_s = parts
            .next()
            .ok_or_else(|| format!("missing patch version in '{input}'"))?;
        if parts.next().is_some() {
            return Err(format!("too many core version components in '{input}'"));
        }

        let major = parse_core_num(major_s, input)?;
        let minor = parse_core_num(minor_s, input)?;
        let patch = parse_core_num(patch_s, input)?;

        let mut pre = Vec::new();
        if let Some(ps) = pre_str {
            for ident in ps.split('.') {
                if ident.is_empty()
                    || !ident
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                {
                    return Err(format!("invalid prerelease identifier '{ident}' in '{input}'"));
                }
                if ident.bytes().all(|b| b.is_ascii_digit()) {
                    if ident.len() > 1 && ident.starts_with('0') {
                        return Err(format!(
                            "leading zero in numeric prerelease identifier '{ident}'"
                        ));
                    }
                    let n = ident
                        .parse::<u64>()
                        .map_err(|e| format!("numeric prerelease overflow: {e}"))?;
                    pre.push(PreId::Numeric(n));
                } else {
                    pre.push(PreId::AlphaNum(ident.to_string()));
                }
            }
        }

        Ok(Self {
            major,
            minor,
            patch,
            pre,
            build,
        })
    }

    pub fn is_prerelease(&self) -> bool {
        !self.pre.is_empty()
    }

    /// Formats the canonical version without build metadata (e.g. `"1.0.2"` or `"1.0.2-beta.1"`).
    pub fn canonical_string(&self) -> String {
        let mut out = format!("{}.{}.{}", self.major, self.minor, self.patch);
        if !self.pre.is_empty() {
            out.push('-');
            for (i, id) in self.pre.iter().enumerate() {
                if i > 0 {
                    out.push('.');
                }
                out.push_str(&id.to_string());
            }
        }
        out
    }
}

fn parse_core_num(part: &str, full: &str) -> Result<u64, String> {
    if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("invalid numeric component '{part}' in '{full}'"));
    }
    if part.len() > 1 && part.starts_with('0') {
        return Err(format!("leading zero in component '{part}' in '{full}'"));
    }
    part.parse::<u64>()
        .map_err(|e| format!("version component overflow in '{full}': {e}"))
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len() && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
    {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

impl PartialEq for SemVer {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for SemVer {}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                // Stable release > prerelease of same major.minor.patch
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => self.pre.cmp(&other.pre),
            })
    }
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.canonical_string())?;
        if let Some(ref b) = self.build {
            write!(f, "+{b}")?;
        }
        Ok(())
    }
}

impl FromStr for SemVer {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_prefixed_and_build_versions() {
        let a = SemVer::parse("v1.0.2").unwrap();
        let b = SemVer::parse("android-v1.0.2").unwrap();
        let c = SemVer::parse("1.0.2+r2").unwrap();
        let d = SemVer::parse("folio-android-v1.0.2-beta.1+build.9").unwrap();

        assert_eq!(a, b);
        assert_eq!(a, c);
        assert_eq!(c.build.as_deref(), Some("r2"));
        assert_eq!(d.major, 1);
        assert_eq!(d.minor, 0);
        assert_eq!(d.patch, 2);
        assert!(d.is_prerelease());
        assert_eq!(d.canonical_string(), "1.0.2-beta.1");
        assert_eq!(d.to_string(), "1.0.2-beta.1+build.9");
    }

    #[test]
    fn follows_semver_2_precedence() {
        let ordered = [
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-alpha.beta",
            "1.0.0-beta",
            "1.0.0-beta.2",
            "1.0.0-beta.11",
            "1.0.0-rc.1",
            "1.0.0",
            "1.0.1",
            "android-v1.0.2-beta.1",
            "v1.0.2",
            "1.1.0",
            "2.0.0",
        ];
        let parsed: Vec<SemVer> = ordered.iter().map(|s| SemVer::parse(s).unwrap()).collect();
        for pair in parsed.windows(2) {
            assert!(
                pair[0] < pair[1],
                "expected {} < {}",
                pair[0],
                pair[1]
            );
        }
    }

    #[test]
    fn rejects_invalid_versions() {
        for bad in ["", "1.0", "1.0.2.3", "01.0.0", "1.0.0-", "1.0.0+", "not-a-ver", "v1.a.0"] {
            assert!(SemVer::parse(bad).is_err(), "expected error for {bad:?}");
        }
    }
}
