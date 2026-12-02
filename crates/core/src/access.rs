use serde::{Deserialize, Serialize};
use thiserror::Error;
use utoipa::ToSchema;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("unknown {kind} '{value}'")]
pub struct ParseError {
    pub(crate) kind: &'static str,
    pub(crate) value: String,
}

macro_rules! wire_enum {
    ($ty:ident, $kind:literal, { $($variant:ident => $text:literal),+ $(,)? }) => {
        impl $ty {
            #[must_use]
            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text),+
                }
            }
        }

        impl ::std::str::FromStr for $ty {
            type Err = $crate::ParseError;

            fn from_str(value: &str) -> Result<Self, $crate::ParseError> {
                match value {
                    $($text => Ok(Self::$variant),)+
                    _ => Err($crate::ParseError { kind: $kind, value: value.to_owned() }),
                }
            }
        }

        impl TryFrom<String> for $ty {
            type Error = $crate::ParseError;

            fn try_from(value: String) -> Result<Self, $crate::ParseError> {
                value.parse()
            }
        }
    };
}
pub(crate) use wire_enum;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Visibility {
    Public,
    Private,
}

wire_enum!(Visibility, "visibility", { Public => "public", Private => "private" });

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Reporter,
    Developer,
    Maintainer,
    Owner,
}

wire_enum!(Role, "role", {
    Reporter => "reporter",
    Developer => "developer",
    Maintainer => "maintainer",
    Owner => "owner",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum TeamRole {
    Reporter,
    Developer,
    Maintainer,
}

wire_enum!(TeamRole, "team role", {
    Reporter => "reporter",
    Developer => "developer",
    Maintainer => "maintainer",
});

impl From<TeamRole> for Role {
    fn from(role: TeamRole) -> Self {
        match role {
            TeamRole::Reporter => Role::Reporter,
            TeamRole::Developer => Role::Developer,
            TeamRole::Maintainer => Role::Maintainer,
        }
    }
}

impl TryFrom<Role> for TeamRole {
    type Error = ParseError;

    fn try_from(role: Role) -> Result<Self, ParseError> {
        role.as_str().parse()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
pub enum Scope {
    #[serde(rename = "repo:read")]
    RepoRead,
    #[serde(rename = "repo:write")]
    RepoWrite,
    #[serde(rename = "admin")]
    Admin,
}

wire_enum!(Scope, "scope", {
    RepoRead => "repo:read",
    RepoWrite => "repo:write",
    Admin => "admin",
});

impl Scope {
    #[must_use]
    pub fn covers(self, action: Action) -> bool {
        match self {
            Scope::RepoWrite => true,
            Scope::RepoRead => action == Action::Read,
            Scope::Admin => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Read,
    Write,
    Manage,
    Delete,
}

impl Action {
    #[must_use]
    pub fn needs(self) -> Role {
        match self {
            Action::Read => Role::Reporter,
            Action::Write => Role::Developer,
            Action::Manage => Role::Maintainer,
            Action::Delete => Role::Owner,
        }
    }
}

#[must_use]
pub fn permits(visibility: Visibility, role: Option<Role>, action: Action) -> bool {
    (visibility == Visibility::Public && action == Action::Read)
        || role.is_some_and(|role| role >= action.needs())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACTIONS: [Action; 4] = [Action::Read, Action::Write, Action::Manage, Action::Delete];

    #[test]
    fn public_repos_are_readable_by_anyone() {
        assert!(permits(Visibility::Public, None, Action::Read));
        for action in [Action::Write, Action::Manage, Action::Delete] {
            assert!(!permits(Visibility::Public, None, action), "{action:?}");
        }
    }

    #[test]
    fn private_repos_need_a_role_even_to_read() {
        for action in ACTIONS {
            assert!(!permits(Visibility::Private, None, action), "{action:?}");
        }
    }

    #[test]
    fn each_role_gets_its_actions_and_no_more() {
        let allowed = [
            (Role::Reporter, [true, false, false, false]),
            (Role::Developer, [true, true, false, false]),
            (Role::Maintainer, [true, true, true, false]),
            (Role::Owner, [true, true, true, true]),
        ];
        for visibility in [Visibility::Public, Visibility::Private] {
            for (role, expected) in allowed {
                let got = ACTIONS.map(|action| permits(visibility, Some(role), action));
                assert_eq!(got, expected, "{visibility:?} {role:?}");
            }
        }
    }

    #[test]
    fn scopes_cover_repo_actions() {
        assert_eq!(
            ACTIONS.map(|action| Scope::RepoRead.covers(action)),
            [true, false, false, false]
        );
        assert_eq!(
            ACTIONS.map(|action| Scope::RepoWrite.covers(action)),
            [true; 4]
        );
        assert_eq!(
            ACTIONS.map(|action| Scope::Admin.covers(action)),
            [false; 4]
        );
    }

    #[test]
    fn database_text_matches_json() {
        macro_rules! check {
            ($($value:expr),+) => {$(
                assert_eq!(serde_json::to_value($value).unwrap(), $value.as_str());
                assert_eq!($value.as_str().parse(), Ok($value));
            )+};
        }
        check!(Visibility::Public, Visibility::Private);
        check!(
            Role::Reporter,
            Role::Developer,
            Role::Maintainer,
            Role::Owner
        );
        check!(Scope::RepoRead, Scope::RepoWrite, Scope::Admin);
        check!(
            TeamRole::Reporter,
            TeamRole::Developer,
            TeamRole::Maintainer
        );
    }

    #[test]
    fn team_roles_stop_below_owner() {
        assert!("owner".parse::<TeamRole>().is_err());
        assert!(TeamRole::try_from(Role::Owner).is_err());
        for role in [
            TeamRole::Reporter,
            TeamRole::Developer,
            TeamRole::Maintainer,
        ] {
            assert_eq!(TeamRole::try_from(Role::from(role)), Ok(role));
            assert!(Role::from(role) < Role::Owner);
        }
    }

    #[test]
    fn unknown_text_is_an_error() {
        assert!("Public".parse::<Visibility>().is_err());
        assert!("admin ".parse::<Scope>().is_err());
        assert!("guest".parse::<Role>().is_err());
    }
}
