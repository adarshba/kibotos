use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use utoipa::ToSchema;

use crate::access::wire_enum;

pub const MAX_PATTERN: usize = 255;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Matcher {
    Any,
    Branch(String),
    Pattern(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum MatcherError {
    #[error("unknown matcher kind '{0}'; use any, branch or pattern")]
    Kind(String),
    #[error("an any matcher takes no value")]
    Value,
    #[error("a branch or pattern is required")]
    Empty,
    #[error("a branch or pattern must not contain whitespace, control characters or NUL")]
    Character,
    #[error("a branch or pattern must be at most {MAX_PATTERN} characters")]
    Long,
}

impl Matcher {
    pub fn parse(kind: &str, value: &str) -> Result<Self, MatcherError> {
        if kind == "any" {
            return if value.is_empty() {
                Ok(Matcher::Any)
            } else {
                Err(MatcherError::Value)
            };
        }
        if value.is_empty() {
            return Err(MatcherError::Empty);
        }
        if value.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(MatcherError::Character);
        }
        if value.chars().count() > MAX_PATTERN {
            return Err(MatcherError::Long);
        }
        match kind {
            "branch" => Ok(Matcher::Branch(value.to_owned())),
            "pattern" => Ok(Matcher::Pattern(value.to_owned())),
            _ => Err(MatcherError::Kind(kind.to_owned())),
        }
    }

    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Matcher::Any => "any",
            Matcher::Branch(_) => "branch",
            Matcher::Pattern(_) => "pattern",
        }
    }

    #[must_use]
    pub fn value(&self) -> &str {
        match self {
            Matcher::Any => "",
            Matcher::Branch(value) | Matcher::Pattern(value) => value,
        }
    }

    #[must_use]
    pub fn matches(&self, refname: &str) -> bool {
        match self {
            Matcher::Any => refname
                .strip_prefix("refs/heads/")
                .is_some_and(|branch| !branch.is_empty()),
            Matcher::Branch(branch) => refname.strip_prefix("refs/heads/") == Some(branch),
            Matcher::Pattern(pattern) => suffix_matches(pattern, refname),
        }
    }
}

impl fmt::Display for Matcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Matcher::Any => f.write_str("any branch"),
            Matcher::Branch(value) | Matcher::Pattern(value) => f.write_str(value),
        }
    }
}

// Bitbucket matches a pattern against a segment-aligned suffix of the full ref name, so a leading
// `**` is implied, and a trailing `/` appends `**`:
// https://confluence.atlassian.com/bitbucketserver/branch-permission-patterns-776639814.html
fn suffix_matches(pattern: &str, refname: &str) -> bool {
    let mut globs = vec!["**"];
    globs.extend(pattern.split('/'));
    if pattern.ends_with('/')
        && let Some(last) = globs.last_mut()
    {
        *last = "**";
    }
    segments_match(&globs, &refname.split('/').collect::<Vec<_>>())
}

pub(crate) fn glob(pattern: &str, branch: &str) -> bool {
    let globs: Vec<&str> = pattern.split('/').collect();
    segments_match(&globs, &branch.split('/').collect::<Vec<_>>())
}

// ok[i][j] says whether globs[i..] matches segments[j..]; no backtracking.
fn segments_match(globs: &[&str], segments: &[&str]) -> bool {
    let (m, n) = (globs.len(), segments.len());
    let mut ok = vec![vec![false; n + 1]; m + 1];
    ok[m][n] = true;
    for i in (0..m).rev() {
        for j in (0..=n).rev() {
            ok[i][j] = if globs[i] == "**" {
                ok[i + 1][j] || (j < n && ok[i][j + 1])
            } else {
                j < n && ok[i + 1][j + 1] && segment_matches(globs[i], segments[j])
            };
        }
    }
    ok[0][0]
}

fn segment_matches(glob: &str, text: &str) -> bool {
    let (glob, text): (Vec<char>, Vec<char>) = (glob.chars().collect(), text.chars().collect());
    let (m, n) = (glob.len(), text.len());
    let mut ok = vec![vec![false; n + 1]; m + 1];
    ok[m][n] = true;
    for i in (0..m).rev() {
        for j in (0..=n).rev() {
            ok[i][j] = match glob[i] {
                '*' => ok[i + 1][j] || (j < n && ok[i][j + 1]),
                '?' => j < n && ok[i + 1][j + 1],
                c => j < n && text[j] == c && ok[i + 1][j + 1],
            };
        }
    }
    ok[0][0]
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema,
)]
#[serde(rename_all = "snake_case")]
#[schema(as = RestrictionKind)]
pub enum Restriction {
    ReadOnly,
    NoDeletes,
    FastForwardOnly,
    PullRequestOnly,
}

wire_enum!(Restriction, "restriction", {
    ReadOnly => "read_only",
    NoDeletes => "no_deletes",
    FastForwardOnly => "fast_forward_only",
    PullRequestOnly => "pull_request_only",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub matcher: Matcher,
    pub kind: Restriction,
    pub exempt: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Create,
    Update { forced: bool },
    Delete,
}

#[must_use]
pub fn applicable(rules: &[Rule], refname: &str) -> Vec<Restriction> {
    let mut kinds: Vec<Restriction> = rules
        .iter()
        .filter(|rule| !rule.exempt && rule.matcher.matches(refname))
        .map(|rule| rule.kind)
        .collect();
    kinds.sort_unstable();
    kinds.dedup();
    kinds
}

#[must_use]
pub fn refuse(kinds: &[Restriction], change: Change) -> Option<Restriction> {
    kinds
        .iter()
        .copied()
        .filter(|kind| match kind {
            Restriction::ReadOnly | Restriction::PullRequestOnly => true,
            Restriction::NoDeletes => change == Change::Delete,
            Restriction::FastForwardOnly => change == Change::Update { forced: true },
        })
        .min()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn pattern(value: &str) -> Matcher {
        Matcher::parse("pattern", value).unwrap()
    }

    #[test]
    fn patterns_match_like_bitbucket() {
        let cases: &[(&str, &[&str], &[&str])] = &[
            (
                "main",
                &["refs/heads/main", "refs/tags/main"],
                &["refs/heads/main2", "refs/heads/xmain", "refs/heads/Main"],
            ),
            (
                "PROJECT-*",
                &["refs/heads/PROJECT-1234", "refs/heads/PROJECT-"],
                &["refs/heads/PROJECT", "refs/heads/feature/PROJECT-1/x"],
            ),
            (
                "release/*",
                &["refs/heads/release/1", "refs/heads/team/release/2.0"],
                &["refs/heads/release", "refs/heads/release/1/hotfix"],
            ),
            (
                "release/**",
                &[
                    "refs/heads/release",
                    "refs/heads/release/1",
                    "refs/heads/release/1/hotfix",
                ],
                &["refs/heads/releases/1"],
            ),
            (
                "hotfix/",
                &[
                    "refs/heads/hotfix/a",
                    "refs/heads/hotfix/a/b",
                    "refs/heads/team/hotfix/x",
                ],
                &["refs/heads/hotfixes/a"],
            ),
            (
                "v?.?",
                &["refs/tags/v1.0", "refs/heads/v2.x"],
                &["refs/tags/v10.0", "refs/tags/v1.0.1"],
            ),
            (
                "refs/tags/**",
                &["refs/tags/v1", "refs/tags/rc/v2"],
                &["refs/heads/v1", "refs/heads/refs/tag/v1"],
            ),
            (
                "*",
                &["refs/heads/main", "refs/tags/v1", "refs/heads/a/b"],
                &[],
            ),
            (
                "heads/**/fix",
                &["refs/heads/fix", "refs/heads/a/b/fix"],
                &["refs/tags/fix"],
            ),
        ];
        for (glob, hits, misses) in cases {
            let matcher = pattern(glob);
            for hit in *hits {
                assert!(matcher.matches(hit), "{glob} should match {hit}");
            }
            for miss in *misses {
                assert!(!matcher.matches(miss), "{glob} should not match {miss}");
            }
        }
    }

    #[test]
    fn any_and_branch_match_only_branches() {
        assert!(Matcher::Any.matches("refs/heads/main"));
        assert!(Matcher::Any.matches("refs/heads/a/b"));
        assert!(!Matcher::Any.matches("refs/tags/v1"));
        assert!(!Matcher::Any.matches("refs/heads/"));
        let main = Matcher::parse("branch", "main").unwrap();
        assert!(main.matches("refs/heads/main"));
        for miss in [
            "refs/tags/main",
            "refs/heads/main/x",
            "refs/heads/team/main",
        ] {
            assert!(!main.matches(miss), "{miss}");
        }
        let nested = Matcher::parse("branch", "feature/*").unwrap();
        assert!(nested.matches("refs/heads/feature/*"));
        assert!(
            !nested.matches("refs/heads/feature/x"),
            "a branch is literal"
        );
    }

    #[test]
    fn long_patterns_match_without_backtracking() {
        let glob = format!("{}x", "*".repeat(200));
        let name = format!("refs/heads/{}", "a".repeat(250));
        assert!(!pattern(&glob).matches(&name));
        let glob = "**/".repeat(60) + "b";
        assert!(pattern(&glob).matches(&format!("refs/heads/{}b", "a/".repeat(80))));
    }

    #[test]
    fn parse_refuses_values_no_ref_can_hold() {
        assert_eq!(Matcher::parse("any", ""), Ok(Matcher::Any));
        assert_eq!(Matcher::parse("any", "x"), Err(MatcherError::Value));
        assert_eq!(Matcher::parse("branch", ""), Err(MatcherError::Empty));
        for bad in ["a b", " main", "main\n", "a\0b", "a\tb", "a\u{7f}"] {
            assert_eq!(
                Matcher::parse("pattern", bad),
                Err(MatcherError::Character),
                "{bad:?}"
            );
        }
        assert_eq!(
            Matcher::parse("pattern", &"a".repeat(256)),
            Err(MatcherError::Long)
        );
        assert!(Matcher::parse("pattern", &"ä".repeat(255)).is_ok());
        assert_eq!(
            Matcher::parse("glob", "x"),
            Err(MatcherError::Kind("glob".into()))
        );
    }

    #[test]
    fn matchers_round_trip_through_json_and_their_parts() {
        for (matcher, wire) in [
            (Matcher::Any, json!({ "kind": "any" })),
            (
                Matcher::Branch("main".into()),
                json!({ "kind": "branch", "value": "main" }),
            ),
            (
                Matcher::Pattern("release/*".into()),
                json!({ "kind": "pattern", "value": "release/*" }),
            ),
        ] {
            assert_eq!(serde_json::to_value(&matcher).unwrap(), wire);
            assert_eq!(
                serde_json::from_value::<Matcher>(wire).unwrap(),
                matcher.clone()
            );
            assert_eq!(Matcher::parse(matcher.kind(), matcher.value()), Ok(matcher));
        }
        assert_eq!(Matcher::Any.to_string(), "any branch");
        assert_eq!(pattern("release/*").to_string(), "release/*");
    }

    fn rule(matcher: Matcher, kind: Restriction, exempt: bool) -> Rule {
        Rule {
            matcher,
            kind,
            exempt,
        }
    }

    #[test]
    fn applicable_keeps_matching_rules_the_actor_is_not_exempt_from() {
        let rules = [
            rule(pattern("release/*"), Restriction::PullRequestOnly, false),
            rule(Matcher::Any, Restriction::NoDeletes, false),
            rule(Matcher::Branch("main".into()), Restriction::ReadOnly, true),
            rule(pattern("main"), Restriction::NoDeletes, false),
            rule(pattern("main"), Restriction::FastForwardOnly, false),
        ];
        assert_eq!(
            applicable(&rules, "refs/heads/main"),
            [Restriction::NoDeletes, Restriction::FastForwardOnly]
        );
        assert_eq!(
            applicable(&rules, "refs/heads/release/1"),
            [Restriction::NoDeletes, Restriction::PullRequestOnly]
        );
        assert_eq!(
            applicable(&rules, "refs/tags/main"),
            [Restriction::NoDeletes, Restriction::FastForwardOnly]
        );
        assert_eq!(applicable(&rules, "refs/tags/v1"), []);
    }

    #[test]
    fn refuse_names_the_first_kind_that_forbids_the_change() {
        use Change::{Create, Delete, Update};
        use Restriction::{FastForwardOnly, NoDeletes, PullRequestOnly, ReadOnly};
        let changes = [
            Create,
            Update { forced: false },
            Update { forced: true },
            Delete,
        ];
        let cases: [(&[Restriction], [Option<Restriction>; 4]); 6] = [
            (&[], [None; 4]),
            (&[ReadOnly], [Some(ReadOnly); 4]),
            (&[NoDeletes], [None, None, None, Some(NoDeletes)]),
            (
                &[FastForwardOnly],
                [None, None, Some(FastForwardOnly), None],
            ),
            (&[PullRequestOnly], [Some(PullRequestOnly); 4]),
            (
                &[NoDeletes, FastForwardOnly, PullRequestOnly],
                [
                    Some(PullRequestOnly),
                    Some(PullRequestOnly),
                    Some(FastForwardOnly),
                    Some(NoDeletes),
                ],
            ),
        ];
        for (kinds, want) in cases {
            assert_eq!(
                changes.map(|change| refuse(kinds, change)),
                want,
                "{kinds:?}"
            );
        }
    }

    #[test]
    fn restrictions_match_their_wire_text() {
        for kind in [
            Restriction::ReadOnly,
            Restriction::NoDeletes,
            Restriction::FastForwardOnly,
            Restriction::PullRequestOnly,
        ] {
            assert_eq!(serde_json::to_value(kind).unwrap(), kind.as_str());
            assert_eq!(kind.as_str().parse(), Ok(kind));
        }
        assert!("no_rewrites".parse::<Restriction>().is_err());
    }
}
