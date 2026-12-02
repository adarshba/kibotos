use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::access::wire_enum;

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
#[schema(as = MergeChecks)]
pub struct Rules {
    #[schema(minimum = 0, maximum = 5)]
    pub required_approvals: u8,
    pub resolved_tasks: bool,
    pub no_needs_work: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    pub approvals: u32,
    pub open_tasks: u32,
    pub needs_work: u32,
    pub draft: bool,
    pub mergeability: Mergeability,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    Approvals { have: u32, need: u8 },
    Tasks { open: u32 },
    NeedsWork { count: u32 },
    Conflicts,
    Draft,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    pub check: Check,
    pub passed: bool,
}

#[must_use]
pub fn checks(rules: &Rules, facts: &Facts) -> Vec<Outcome> {
    let mut outcomes = Vec::with_capacity(5);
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
        };
        assert_eq!(
            serde_json::to_value(rules).unwrap(),
            serde_json::json!({ "required_approvals": 1, "resolved_tasks": true, "no_needs_work": false })
        );
    }
}
