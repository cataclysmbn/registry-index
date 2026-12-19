//! The version and range grammar of `jsr:@std/semver`, which the registry site and updater use.
//!
//! Versions parse with the `semver` crate. Ranges use npm syntax (`>=1.0.0 <2.0.0`, `1.x || 2`,
//! `1.0.0 - 2.0.0`) that `semver::VersionReq` does not read, so they follow `parse_range.ts`.

use std::sync::LazyLock;

use regress::Regex;

use crate::js;

const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const MAX_LENGTH: usize = 256;

/// `parse` from `@std/semver`: trims, accepts one leading `v`, and keeps numbers JavaScript-safe.
pub fn parse(value: &str) -> Option<semver::Version> {
    if value.encode_utf16().count() > MAX_LENGTH {
        return None;
    }
    let value = js::trim(value);
    let version = semver::Version::parse(value.strip_prefix('v').unwrap_or(value)).ok()?;
    [version.major, version.minor, version.patch]
        .iter()
        .all(|number| *number <= MAX_SAFE_INTEGER)
        .then_some(version)
}

const NUMERIC: &str = r"0|[1-9]\d*";
const NON_NUMERIC: &str = r"\d*[a-zA-Z-][a-zA-Z0-9-]*";
const COMPARATOR: &str = "(?:<|>)?=?";

fn grammar() -> (String, String) {
    let identifier = format!("(?:{NUMERIC}|{NON_NUMERIC})");
    let prerelease = format!(r"(?:-(?<prerelease>{identifier}(?:\.{identifier})*))");
    let build = r"(?:\+(?<buildmetadata>[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))";
    let full = format!(
        r"v?(?<major>{NUMERIC})\.(?<minor>{NUMERIC})\.(?<patch>{NUMERIC}){prerelease}?{build}?"
    );
    let part = format!(r"{NUMERIC}|x|X|\*");
    let xrange = format!(
        r"[v=\s]*(?<major>{part})(?:\.(?<minor>{part})(?:\.(?<patch>{part}){prerelease}?{build}?)?)?"
    );
    (full, xrange)
}

struct Grammar {
    operator_space: Regex,
    or: Regex,
    space: Regex,
    hyphen_left: Regex,
    hyphen: Regex,
    hyphen_right: Regex,
    operator_xrange: Regex,
    comparator: Regex,
}

static GRAMMAR: LazyLock<Grammar> = LazyLock::new(|| {
    let (full, xrange) = grammar();
    Grammar {
        operator_space: js::regex(r"(?<=<|>|=|~|\^)(\s+)", ""),
        or: js::regex(r"\s*\|\|\s*", ""),
        space: js::regex(r"\s+", ""),
        hyphen_left: js::regex(&format!("^{xrange}"), ""),
        hyphen: js::regex(r"^\s+-\s+", ""),
        hyphen_right: js::regex(&format!(r"^{xrange}\s*$"), ""),
        operator_xrange: js::regex(
            &format!(r"^(?<operator>~>?|\^|{COMPARATOR})\s*{xrange}$"),
            "",
        ),
        comparator: js::regex(&format!(r"^(?<operator>{COMPARATOR})\s*({full})$|^$"), ""),
    }
});

/// Whether `tryParseRange` from `@std/semver` accepts the range.
pub fn is_range(value: &str) -> bool {
    let grammar = &*GRAMMAR;
    let compact = js::split(&grammar.operator_space, value).concat();
    js::split(&grammar.or, &compact).into_iter().all(|range| {
        hyphen_range(grammar, range)
            || js::split(&grammar.space, range)
                .into_iter()
                .all(|part| operator_range(grammar, part))
    })
}

fn hyphen_range(grammar: &Grammar, range: &str) -> bool {
    let Some(left) = grammar.hyphen_left.find(range) else {
        return false;
    };
    let rest = &range[left.end()..];
    let Some(hyphen) = grammar.hyphen.find(rest) else {
        return false;
    };
    grammar.hyphen_right.find(&rest[hyphen.end()..]).is_some()
}

fn operator_range(grammar: &Grammar, part: &str) -> bool {
    if grammar.operator_xrange.find(part).is_some() {
        return true;
    }
    let Some(found) = grammar.comparator.find(part) else {
        return false;
    };
    ["major", "minor", "patch"].iter().all(|name| {
        found.named_group(name).is_none_or(|range| {
            part[range]
                .parse::<u64>()
                .is_ok_and(|n| n <= MAX_SAFE_INTEGER)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_follow_std_semver() {
        for (version, valid) in [
            ("1.0.0", true),
            ("v1.0.0", true),
            (" 1.0.0", true),
            ("1.0.0+build", true),
            ("1.2.3-0a", true),
            ("=1.0.0", false),
            ("1.0", false),
            ("01.0.0", false),
            ("1.0.0-beta.01", false),
            ("1.0.0-beta..1", false),
            ("999999999999999999999.0.0", false),
            ("9007199254740992.0.0", false),
        ] {
            assert_eq!(parse(version).is_some(), valid, "{version}");
        }
    }

    #[test]
    fn ranges_follow_std_semver() {
        for (range, valid) in [
            (">=1.0.0", true),
            (">=0.12.0 <1.0.0", true),
            ("^1.0.0", true),
            ("~1.2", true),
            ("1.x", true),
            ("*", true),
            ("1.0.0 - 2.0.0", true),
            (">=1 || <0.5", true),
            ("v1.0.0", true),
            ("=1.0.0", true),
            (">= 1.0.0", true),
            ("", true),
            (" ", true),
            ("x", true),
            ("1.2.3-beta", true),
            ("<=1.2.3-beta.1", true),
            ("^0.0", true),
            ("1.0.0 || ", true),
            ("||", true),
            ("latest", false),
            ("1.0.0,2.0.0", false),
            (">=1.0.0, <2", false),
            (">1.0.0-", false),
            ("not a range", false),
        ] {
            assert_eq!(is_range(range), valid, "{range:?}");
        }
    }
}
