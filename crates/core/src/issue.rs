use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::access::wire_enum;
use crate::{Action, Role, Strategy, Visibility, permits};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum IssueState {
    Open,
    Closed,
}

wire_enum!(IssueState, "issue state", { Open => "open", Closed => "closed" });

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum MilestoneState {
    Open,
    Closed,
}

wire_enum!(MilestoneState, "milestone state", { Open => "open", Closed => "closed" });

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    Open,
    Comment,
    Edit,
    SetState,
    Triage,
    EditComment,
    DeleteComment,
    Review,
    Merge,
}

#[must_use]
pub fn may(visibility: Visibility, role: Option<Role>, own: bool, act: Act) -> bool {
    let can = |action| permits(visibility, role, action);
    can(Action::Read)
        && match act {
            Act::Open | Act::Comment => true,
            Act::Edit | Act::SetState => own || can(Action::Write),
            Act::Triage | Act::Merge => can(Action::Write),
            Act::Review => !own && role.is_some(),
            Act::EditComment => own,
            Act::DeleteComment => own || can(Action::Manage),
        }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    Closed,
    Reopened,
    Labelled {
        name: String,
        color: String,
    },
    Unlabelled {
        name: String,
        color: String,
    },
    Assigned {
        user: String,
    },
    Unassigned {
        user: String,
    },
    Milestoned {
        #[schema(required = true)]
        from: Option<String>,
        #[schema(required = true)]
        to: Option<String>,
    },
    TitleChanged {
        from: String,
        to: String,
    },
    Referenced {
        source: i64,
    },
    Updated {
        from: String,
        to: String,
        added: u32,
        forced: bool,
    },
    ReviewerAdded {
        user: String,
    },
    ReviewerRemoved {
        user: String,
    },
    Approved,
    Unapproved,
    NeedsWork,
    Merged {
        strategy: Strategy,
        sha: String,
    },
    Declined,
    Retargeted {
        from: String,
        to: String,
    },
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const ACTS: [Act; 9] = [
        Act::Open,
        Act::Comment,
        Act::Edit,
        Act::SetState,
        Act::Triage,
        Act::EditComment,
        Act::DeleteComment,
        Act::Review,
        Act::Merge,
    ];

    #[test]
    fn may_follows_role_ownership_and_visibility() {
        let roles = [
            None,
            Some(Role::Reporter),
            Some(Role::Developer),
            Some(Role::Maintainer),
            Some(Role::Owner),
        ];
        let expect = |visibility: Visibility, role: Option<Role>, own: bool| -> [bool; 9] {
            match (visibility, role, own) {
                (Visibility::Private, None, _) => [false; 9],
                (_, None | Some(Role::Reporter), false) => [
                    true,
                    true,
                    false,
                    false,
                    false,
                    false,
                    false,
                    role.is_some(),
                    false,
                ],
                (_, None | Some(Role::Reporter), true) => {
                    [true, true, true, true, false, true, true, false, false]
                }
                (_, Some(Role::Developer), own) => {
                    [true, true, true, true, true, own, own, !own, true]
                }
                (_, Some(_), own) => [true, true, true, true, true, own, true, !own, true],
            }
        };
        let mut checked = 0;
        for visibility in [Visibility::Public, Visibility::Private] {
            for role in roles {
                for own in [false, true] {
                    let got = ACTS.map(|act| may(visibility, role, own, act));
                    assert_eq!(
                        got,
                        expect(visibility, role, own),
                        "{visibility:?} {role:?} own={own}"
                    );
                    checked += 1;
                }
            }
        }
        assert_eq!(checked, 20);
    }

    #[test]
    fn events_serialize_tagged_by_kind() {
        let cases = [
            (Event::Closed, json!({ "kind": "closed" })),
            (Event::Reopened, json!({ "kind": "reopened" })),
            (
                Event::Labelled {
                    name: "bug".into(),
                    color: "#d73a4a".into(),
                },
                json!({ "kind": "labelled", "name": "bug", "color": "#d73a4a" }),
            ),
            (
                Event::Unassigned {
                    user: "carol".into(),
                },
                json!({ "kind": "unassigned", "user": "carol" }),
            ),
            (
                Event::Milestoned {
                    from: None,
                    to: Some("v1".into()),
                },
                json!({ "kind": "milestoned", "from": null, "to": "v1" }),
            ),
            (
                Event::TitleChanged {
                    from: "a".into(),
                    to: "b".into(),
                },
                json!({ "kind": "title_changed", "from": "a", "to": "b" }),
            ),
            (
                Event::Referenced { source: 2 },
                json!({ "kind": "referenced", "source": 2 }),
            ),
            (
                Event::Updated {
                    from: "a".into(),
                    to: "b".into(),
                    added: 2,
                    forced: true,
                },
                json!({ "kind": "updated", "from": "a", "to": "b", "added": 2, "forced": true }),
            ),
            (
                Event::ReviewerAdded { user: "bob".into() },
                json!({ "kind": "reviewer_added", "user": "bob" }),
            ),
            (Event::NeedsWork, json!({ "kind": "needs_work" })),
            (
                Event::Merged {
                    strategy: Strategy::FastForward,
                    sha: "c".into(),
                },
                json!({ "kind": "merged", "strategy": "fast_forward", "sha": "c" }),
            ),
            (
                Event::Retargeted {
                    from: "main".into(),
                    to: "next".into(),
                },
                json!({ "kind": "retargeted", "from": "main", "to": "next" }),
            ),
        ];
        for (event, wire) in cases {
            assert_eq!(serde_json::to_value(&event).unwrap(), wire);
            assert_eq!(serde_json::from_value::<Event>(wire).unwrap(), event);
        }
    }

    #[test]
    fn states_match_their_wire_text() {
        for state in [IssueState::Open, IssueState::Closed] {
            assert_eq!(serde_json::to_value(state).unwrap(), state.as_str());
            assert_eq!(state.as_str().parse(), Ok(state));
        }
        for state in [MilestoneState::Open, MilestoneState::Closed] {
            assert_eq!(serde_json::to_value(state).unwrap(), state.as_str());
            assert_eq!(state.as_str().parse(), Ok(state));
        }
        assert!("all".parse::<IssueState>().is_err());
    }
}
