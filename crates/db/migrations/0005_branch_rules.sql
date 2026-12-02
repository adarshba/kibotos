alter table branch_permissions
    add column matcher text not null default 'pattern' check (matcher in ('any', 'branch', 'pattern')),
    add column position integer not null default 0,
    drop constraint branch_permissions_kind_check,
    add constraint branch_permissions_kind_check
        check (kind in ('read_only', 'no_deletes', 'fast_forward_only', 'pull_request_only')),
    drop constraint branch_permissions_pattern_check,
    add constraint branch_permissions_pattern_check
        check ((matcher = 'any') = (pattern = '') and length(pattern) <= 255),
    drop constraint branch_permissions_repo_id_pattern_kind_key,
    add constraint branch_permissions_rule_key unique (repo_id, matcher, pattern, kind);

alter table default_reviewers
    add column source_matcher text not null default 'any' check (source_matcher in ('any', 'branch', 'pattern')),
    add column target_matcher text not null default 'any' check (target_matcher in ('any', 'branch', 'pattern')),
    alter column source_pattern set default '',
    alter column target_pattern set default '',
    drop constraint default_reviewers_source_pattern_check,
    drop constraint default_reviewers_target_pattern_check,
    add constraint default_reviewers_source_check
        check ((source_matcher = 'any') = (source_pattern = '') and length(source_pattern) <= 255),
    add constraint default_reviewers_target_check
        check ((target_matcher = 'any') = (target_pattern = '') and length(target_pattern) <= 255),
    add constraint default_reviewers_required_approvals_max check (required_approvals <= 20);
