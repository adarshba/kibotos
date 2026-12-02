use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::access::wire_enum;
use crate::branch::Matcher;
use crate::ci::PipelineStatus;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum PullState {
    Open,
    Merged,
    Declined,
}

wire_enum!(PullState, "pull request state", {
    Open => "open",
    Merged => "merged",
    Declined => "declined",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Strategy {
    Merge,
    Squash,
    FastForward,
}

wire_enum!(Strategy, "merge strategy", {
    Merge => "merge",
    Squash => "squash",
    FastForward => "fast_forward",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReviewState {
    Pending,
    Approved,
    NeedsWork,
}

wire_enum!(ReviewState, "review state", {
    Pending => "pending",
    Approved => "approved",
    NeedsWork => "needs_work",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum TaskState {
    Open,
    Resolved,
}

wire_enum!(TaskState, "task state", { Open => "open", Resolved => "resolved" });

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Old,
    New,
}

wire_enum!(Side, "side", { Old => "old", New => "new" });

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mergeability {
    Clean { fast_forward: bool },
    Conflicted { paths: Vec<String> },
    Unrelated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = MergeChecks)]
pub struct Rules {
    #[schema(minimum = 0, maximum = 5)]
    pub required_approvals: u8,
    pub resolved_tasks: bool,
    pub no_needs_work: bool,
    /// Merge only when the newest pipeline on every ref at the head commit succeeded
    #[serde(default)]
    pub passing_ci: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Condition {
    pub source: Matcher,
    pub target: Matcher,
    pub reviewers: Vec<String>,
    pub required: u8,
}

impl Condition {
    #[must_use]
    pub fn applies(&self, source: &str, target: &str) -> bool {
        self.source.matches(&format!("refs/heads/{source}"))
            && self.target.matches(&format!("refs/heads/{target}"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quota {
    pub have: u32,
    pub need: u32,
    pub reviewers: Vec<String>,
}

#[must_use]
pub fn quotas(
    conditions: &[Condition],
    source: &str,
    target: &str,
    author: Option<&str>,
    approved: &[&str],
) -> Vec<Quota> {
    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    conditions
        .iter()
        .filter(|condition| condition.applies(source, target))
        .map(|condition| {
            let reviewers: Vec<String> = condition
                .reviewers
                .iter()
                .filter(|reviewer| Some(reviewer.as_str()) != author)
                .cloned()
                .collect();
            let have = reviewers
                .iter()
                .filter(|reviewer| approved.contains(&reviewer.as_str()))
                .count();
            Quota {
                have: count(have),
                need: u32::from(condition.required).min(count(reviewers.len())),
                reviewers,
            }
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    pub approvals: u32,
    pub open_tasks: u32,
    pub needs_work: u32,
    pub draft: bool,
    pub mergeability: Mergeability,
    pub default_reviewers: Vec<Quota>,
    pub target_read_only: bool,
    pub ci: Option<(i64, PipelineStatus)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Check {
    Approvals {
        have: u32,
        need: u8,
    },
    Tasks {
        open: u32,
    },
    NeedsWork {
        count: u32,
    },
    DefaultReviewers {
        have: u32,
        need: u32,
        reviewers: Vec<String>,
    },
    Ci {
        pipeline: Option<i64>,
        status: Option<PipelineStatus>,
    },
    ReadOnly,
    Conflicts,
    Draft,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub check: Check,
    pub passed: bool,
}

#[must_use]
pub fn checks(rules: &Rules, facts: &Facts) -> Vec<Outcome> {
    let mut outcomes = Vec::with_capacity(6 + facts.default_reviewers.len());
    if rules.required_approvals > 0 {
        outcomes.push(Outcome {
            check: Check::Approvals {
                have: facts.approvals,
                need: rules.required_approvals,
            },
            passed: facts.approvals >= u32::from(rules.required_approvals),
        });
    }
    if rules.resolved_tasks {
        outcomes.push(Outcome {
            check: Check::Tasks {
                open: facts.open_tasks,
            },
            passed: facts.open_tasks == 0,
        });
    }
    if rules.no_needs_work {
        outcomes.push(Outcome {
            check: Check::NeedsWork {
                count: facts.needs_work,
            },
            passed: facts.needs_work == 0,
        });
    }
    for quota in facts
        .default_reviewers
        .iter()
        .filter(|quota| quota.need > 0)
    {
        outcomes.push(Outcome {
            check: Check::DefaultReviewers {
                have: quota.have,
                need: quota.need,
                reviewers: quota.reviewers.clone(),
            },
            passed: quota.have >= quota.need,
        });
    }
    if rules.passing_ci {
        outcomes.push(Outcome {
            check: Check::Ci {
                pipeline: facts.ci.map(|ci| ci.0),
                status: facts.ci.map(|ci| ci.1),
            },
            passed: facts.ci.is_some_and(|ci| ci.1 == PipelineStatus::Succeeded),
        });
    }
    if facts.target_read_only {
        outcomes.push(Outcome {
            check: Check::ReadOnly,
            passed: false,
        });
    }
    outcomes.push(Outcome {
        check: Check::Conflicts,
        passed: matches!(facts.mergeability, Mergeability::Clean { .. }),
    });
    outcomes.push(Outcome {
        check: Check::Draft,
        passed: !facts.draft,
    });
    outcomes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> Facts {
        Facts {
            approvals: 0,
            open_tasks: 0,
            needs_work: 0,
            draft: false,
            mergeability: Mergeability::Clean {
                fast_forward: false,
            },
            default_reviewers: Vec::new(),
            target_read_only: false,
            ci: None,
        }
    }

    fn failed(rules: Rules, facts: &Facts) -> Vec<Check> {
        checks(&rules, facts)
            .into_iter()
            .filter(|outcome| !outcome.passed)
            .map(|outcome| outcome.check)
            .collect()
    }

    #[test]
    fn no_rules_still_check_conflicts_and_draft() {
        let kinds: Vec<Check> = checks(&Rules::default(), &facts())
            .into_iter()
            .map(|outcome| outcome.check)
            .collect();
        assert_eq!(kinds, [Check::Conflicts, Check::Draft]);
        assert_eq!(failed(Rules::default(), &facts()), []);
    }

    #[test]
    fn each_rule_fails_on_its_own_fact() {
        let all = Rules {
            required_approvals: 2,
            resolved_tasks: true,
            no_needs_work: true,
            passing_ci: false,
        };
        let cases = [
            (facts(), vec![Check::Approvals { have: 0, need: 2 }]),
            (
                Facts {
                    approvals: 1,
                    ..facts()
                },
                vec![Check::Approvals { have: 1, need: 2 }],
            ),
            (
                Facts {
                    approvals: 2,
                    ..facts()
                },
                vec![],
            ),
            (
                Facts {
                    approvals: 3,
                    open_tasks: 2,
                    ..facts()
                },
                vec![Check::Tasks { open: 2 }],
            ),
            (
                Facts {
                    approvals: 2,
                    needs_work: 1,
                    ..facts()
                },
                vec![Check::NeedsWork { count: 1 }],
            ),
            (
                Facts {
                    approvals: 2,
                    mergeability: Mergeability::Conflicted {
                        paths: vec!["a".into()],
                    },
                    ..facts()
                },
                vec![Check::Conflicts],
            ),
            (
                Facts {
                    approvals: 2,
                    mergeability: Mergeability::Unrelated,
                    ..facts()
                },
                vec![Check::Conflicts],
            ),
            (
                Facts {
                    approvals: 2,
                    draft: true,
                    ..facts()
                },
                vec![Check::Draft],
            ),
        ];
        for (facts, want) in cases {
            assert_eq!(failed(all, &facts), want, "{facts:?}");
        }
    }

    #[test]
    fn passing_ci_passes_only_on_a_succeeded_pipeline() {
        let rules = Rules {
            passing_ci: true,
            ..Rules::default()
        };
        let ci = |found: Option<(i64, PipelineStatus)>| Check::Ci {
            pipeline: found.map(|ci| ci.0),
            status: found.map(|ci| ci.1),
        };
        assert_eq!(failed(rules, &facts()), [ci(None)]);
        for status in [
            PipelineStatus::Queued,
            PipelineStatus::Running,
            PipelineStatus::Failed,
            PipelineStatus::Canceled,
        ] {
            let found = Some((12, status));
            let busy = Facts {
                ci: found,
                ..facts()
            };
            assert_eq!(failed(rules, &busy), [ci(found)], "{status:?}");
        }
        let green = Facts {
            ci: Some((12, PipelineStatus::Succeeded)),
            ..facts()
        };
        assert_eq!(failed(rules, &green), []);
        assert_eq!(checks(&rules, &green).len(), 3);
        assert_eq!(failed(Rules::default(), &facts()), []);
    }

    #[test]
    fn disabled_rules_ignore_their_facts() {
        let busy = Facts {
            open_tasks: 4,
            needs_work: 2,
            ..facts()
        };
        assert_eq!(failed(Rules::default(), &busy), []);
        assert_eq!(checks(&Rules::default(), &busy).len(), 2);
    }

    #[test]
    fn enums_match_their_wire_text() {
        macro_rules! check {
            ($($value:expr),+) => {$(
                assert_eq!(serde_json::to_value($value).unwrap(), $value.as_str());
                assert_eq!($value.as_str().parse(), Ok($value));
            )+};
        }
        check!(PullState::Open, PullState::Merged, PullState::Declined);
        check!(Strategy::Merge, Strategy::Squash, Strategy::FastForward);
        check!(
            ReviewState::Pending,
            ReviewState::Approved,
            ReviewState::NeedsWork
        );
        check!(TaskState::Open, TaskState::Resolved);
        check!(Side::Old, Side::New);
        assert!("fast-forward".parse::<Strategy>().is_err());
    }

    #[test]
    fn rules_serialize_as_merge_checks() {
        let rules = Rules {
            required_approvals: 1,
            resolved_tasks: true,
            no_needs_work: false,
            passing_ci: true,
        };
        assert_eq!(
            serde_json::to_value(rules).unwrap(),
            serde_json::json!({ "required_approvals": 1, "resolved_tasks": true, "no_needs_work": false, "passing_ci": true })
        );
        let before: Rules = serde_json::from_value(serde_json::json!({ "required_approvals": 0, "resolved_tasks": false, "no_needs_work": false })).unwrap();
        assert!(!before.passing_ci);
    }

    fn condition(source: Matcher, target: &str, reviewers: &[&str], required: u8) -> Condition {
        Condition {
            source,
            target: Matcher::Branch(target.into()),
            reviewers: reviewers.iter().map(|name| (*name).to_owned()).collect(),
            required,
        }
    }

    #[test]
    fn quotas_cap_need_at_the_eligible_reviewers_and_skip_the_author() {
        let conditions = [
            condition(Matcher::Any, "main", &["bob", "carol"], 2),
            condition(
                Matcher::Pattern("feature/*".into()),
                "main",
                &["alice", "dave"],
                2,
            ),
            condition(Matcher::Any, "next", &["erin"], 1),
            condition(Matcher::Any, "main", &["alice"], 1),
        ];
        let quota = |have, need, reviewers: &[&str]| Quota {
            have,
            need,
            reviewers: reviewers.iter().map(|name| (*name).to_owned()).collect(),
        };
        assert_eq!(
            quotas(
                &conditions,
                "feature/x",
                "main",
                Some("alice"),
                &["carol", "dave", "erin"]
            ),
            [
                quota(1, 2, &["bob", "carol"]),
                quota(1, 1, &["dave"]),
                quota(0, 0, &[]),
            ]
        );
        assert_eq!(
            quotas(&conditions, "fix", "main", None, &["alice"]),
            [quota(0, 2, &["bob", "carol"]), quota(1, 1, &["alice"])]
        );
        assert_eq!(quotas(&conditions, "fix", "release", None, &[]), []);
    }

    #[test]
    fn default_reviewers_and_read_only_targets_add_checks() {
        let quota = |have, need| Quota {
            have,
            need,
            reviewers: vec!["bob".into(), "carol".into()],
        };
        let busy = Facts {
            default_reviewers: vec![quota(1, 2), quota(0, 0), quota(2, 2)],
            target_read_only: true,
            ..facts()
        };
        let kinds: Vec<(Check, bool)> = checks(&Rules::default(), &busy)
            .into_iter()
            .map(|outcome| (outcome.check, outcome.passed))
            .collect();
        let reviewers = vec!["bob".to_owned(), "carol".to_owned()];
        assert_eq!(
            kinds,
            [
                (
                    Check::DefaultReviewers {
                        have: 1,
                        need: 2,
                        reviewers: reviewers.clone()
                    },
                    false
                ),
                (
                    Check::DefaultReviewers {
                        have: 2,
                        need: 2,
                        reviewers
                    },
                    true
                ),
                (Check::ReadOnly, false),
                (Check::Conflicts, true),
                (Check::Draft, true),
            ]
        );
    }
}
