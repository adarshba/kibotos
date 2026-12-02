use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::access::wire_enum;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ImportStatus {
    Running,
    Succeeded,
    Failed,
    Canceled,
    Interrupted,
}

wire_enum!(ImportStatus, "import status", {
    Running => "running",
    Succeeded => "succeeded",
    Failed => "failed",
    Canceled => "canceled",
    Interrupted => "interrupted",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ImportVia {
    Api,
    Cli,
}

wire_enum!(ImportVia, "import origin", { Api => "api", Cli => "cli" });

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    Project,
    Repo,
    Git,
    MergeChecks,
    Permissions,
    BranchPermissions,
    DefaultReviewers,
    Pull,
}

wire_enum!(ItemKind, "import item kind", {
    Project => "project",
    Repo => "repo",
    Git => "git",
    MergeChecks => "merge_checks",
    Permissions => "permissions",
    BranchPermissions => "branch_permissions",
    DefaultReviewers => "default_reviewers",
    Pull => "pull",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ItemStatus {
    Pending,
    Imported,
    Updated,
    Unchanged,
    Skipped,
    Failed,
}

wire_enum!(ItemStatus, "import item status", {
    Pending => "pending",
    Imported => "imported",
    Updated => "updated",
    Unchanged => "unchanged",
    Skipped => "skipped",
    Failed => "failed",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LinkKind {
    Project,
    Repo,
    Git,
    Pull,
    Comment,
    Task,
    Activity,
}

wire_enum!(LinkKind, "import link kind", {
    Project => "project",
    Repo => "repo",
    Git => "git",
    Pull => "pull",
    Comment => "comment",
    Task => "task",
    Activity => "activity",
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_round_trip_through_their_wire_names() {
        for status in [
            ItemStatus::Pending,
            ItemStatus::Imported,
            ItemStatus::Updated,
            ItemStatus::Unchanged,
            ItemStatus::Skipped,
            ItemStatus::Failed,
        ] {
            assert_eq!(status.as_str().parse::<ItemStatus>(), Ok(status));
        }
        assert_eq!(
            "merge_checks".parse::<ItemKind>(),
            Ok(ItemKind::MergeChecks)
        );
        assert!("done".parse::<ImportStatus>().is_err());
    }
}
