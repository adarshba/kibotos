-- Users and orgs share one URL and on-disk namespace (data/repos/<owner>/), so
-- their names live in one table and each row is typed by kind.
create table owners (
    id bigint generated always as identity primary key,
    kind text not null check (kind in ('user', 'org')),
    name text not null unique
        check (
            name ~ '^[a-z0-9][a-z0-9._-]{0,62}$'
            and name !~ '\.\.'
            and name !~ '\.(git|lock)$'
        ),
    created_at timestamptz not null default now(),
    unique (id, kind)
);

create table users (
    id bigint primary key,
    kind text not null default 'user' check (kind = 'user'),
    email text not null check (email ~ '^[^@\s]+@[^@\s]+$'),
    display_name text not null default '',
    password_hash text not null,
    is_admin boolean not null default false,
    created_at timestamptz not null default now(),
    foreign key (id, kind) references owners (id, kind) on delete cascade
);
create unique index users_email_key on users (lower(email));

create table sessions (
    id bigint generated always as identity primary key,
    token_hash bytea not null unique,
    user_id bigint not null references users (id) on delete cascade,
    created_at timestamptz not null default now(),
    expires_at timestamptz not null,
    check (expires_at > created_at)
);
create index sessions_user_id_idx on sessions (user_id);
create index sessions_expires_at_idx on sessions (expires_at);

create table access_tokens (
    id bigint generated always as identity primary key,
    user_id bigint not null references users (id) on delete cascade,
    name text not null check (length(name) between 1 and 100),
    token_hash bytea not null unique,
    scopes text[] not null
        check (cardinality(scopes) > 0 and scopes <@ array['repo:read', 'repo:write', 'admin']),
    created_at timestamptz not null default now(),
    expires_at timestamptz,
    last_used_at timestamptz,
    unique (user_id, name)
);

create table ssh_keys (
    id bigint generated always as identity primary key,
    user_id bigint not null references users (id) on delete cascade,
    title text not null check (length(title) between 1 and 100),
    public_key text not null,
    fingerprint text not null unique,
    created_at timestamptz not null default now(),
    last_used_at timestamptz
);
create index ssh_keys_user_id_idx on ssh_keys (user_id);

create table orgs (
    id bigint primary key,
    kind text not null default 'org' check (kind = 'org'),
    display_name text not null default '',
    description text not null default '',
    created_at timestamptz not null default now(),
    foreign key (id, kind) references owners (id, kind) on delete cascade
);

create table org_members (
    org_id bigint not null references orgs (id) on delete cascade,
    user_id bigint not null references users (id) on delete cascade,
    role text not null check (role in ('owner', 'maintainer', 'developer', 'reporter')),
    created_at timestamptz not null default now(),
    primary key (org_id, user_id)
);
create index org_members_user_id_idx on org_members (user_id);

create table repos (
    id bigint generated always as identity primary key,
    owner_id bigint not null references owners (id) on delete restrict,
    name text not null
        check (
            name ~ '^[a-z0-9][a-z0-9._-]{0,62}$'
            and name !~ '\.\.'
            and name !~ '\.(git|lock)$'
        ),
    description text not null default '',
    visibility text not null default 'private' check (visibility in ('public', 'private')),
    default_branch text not null default 'main',
    required_approvals integer not null default 0 check (required_approvals >= 0),
    require_passing_ci boolean not null default false,
    require_resolved_tasks boolean not null default false,
    -- Issues and pull requests share one counter so `#N` names exactly one of them.
    next_number bigint not null default 1 check (next_number > 0),
    created_at timestamptz not null default now(),
    updated_at timestamptz not null default now(),
    unique (owner_id, name)
);

create table collaborators (
    repo_id bigint not null references repos (id) on delete cascade,
    user_id bigint not null references users (id) on delete cascade,
    role text not null check (role in ('owner', 'maintainer', 'developer', 'reporter')),
    created_at timestamptz not null default now(),
    primary key (repo_id, user_id)
);
create index collaborators_user_id_idx on collaborators (user_id);

create table labels (
    id bigint generated always as identity primary key,
    repo_id bigint not null references repos (id) on delete cascade,
    name text not null check (length(name) between 1 and 50),
    color text not null check (color ~ '^#[0-9a-f]{6}$'),
    description text not null default '',
    unique (repo_id, id)
);
create unique index labels_repo_id_name_key on labels (repo_id, lower(name));

create table milestones (
    id bigint generated always as identity primary key,
    repo_id bigint not null references repos (id) on delete cascade,
    title text not null check (length(title) between 1 and 100),
    description text not null default '',
    state text not null default 'open' check (state in ('open', 'closed')),
    due_on date,
    created_at timestamptz not null default now(),
    closed_at timestamptz,
    check ((state = 'closed') = (closed_at is not null)),
    unique (repo_id, id)
);
create unique index milestones_repo_id_title_key on milestones (repo_id, lower(title));

-- Cross-row references carry repo_id (or pr_id) so a row can never point into
-- another repo's milestones, labels or pull requests, or another PR's comments.
create table issues (
    id bigint generated always as identity primary key,
    repo_id bigint not null references repos (id) on delete cascade,
    number bigint not null check (number > 0),
    author_id bigint references users (id) on delete set null,
    title text not null check (length(title) between 1 and 255),
    body text not null default '',
    state text not null default 'open' check (state in ('open', 'closed')),
    milestone_id bigint,
    created_at timestamptz not null default now(),
    updated_at timestamptz not null default now(),
    closed_at timestamptz,
    check ((state = 'closed') = (closed_at is not null)),
    unique (repo_id, number),
    unique (repo_id, id),
    foreign key (repo_id, milestone_id) references milestones (repo_id, id)
        on delete set null (milestone_id)
);
create index issues_repo_id_state_idx on issues (repo_id, state);
create index issues_author_id_idx on issues (author_id) where author_id is not null;
create index issues_milestone_id_idx on issues (repo_id, milestone_id) where milestone_id is not null;

create table issue_labels (
    repo_id bigint not null,
    issue_id bigint not null,
    label_id bigint not null,
    primary key (repo_id, issue_id, label_id),
    foreign key (repo_id, issue_id) references issues (repo_id, id) on delete cascade,
    foreign key (repo_id, label_id) references labels (repo_id, id) on delete cascade
);
create index issue_labels_label_id_idx on issue_labels (repo_id, label_id);

create table issue_assignees (
    issue_id bigint not null references issues (id) on delete cascade,
    user_id bigint not null references users (id) on delete cascade,
    primary key (issue_id, user_id)
);
create index issue_assignees_user_id_idx on issue_assignees (user_id);

create table issue_comments (
    id bigint generated always as identity primary key,
    issue_id bigint not null references issues (id) on delete cascade,
    author_id bigint references users (id) on delete set null,
    body text not null check (length(body) > 0),
    created_at timestamptz not null default now(),
    updated_at timestamptz not null default now()
);
create index issue_comments_issue_id_idx on issue_comments (issue_id);
create index issue_comments_author_id_idx on issue_comments (author_id) where author_id is not null;

create table pull_requests (
    id bigint generated always as identity primary key,
    repo_id bigint not null references repos (id) on delete cascade,
    number bigint not null check (number > 0),
    author_id bigint references users (id) on delete set null,
    title text not null check (length(title) between 1 and 255),
    body text not null default '',
    source_branch text not null check (length(source_branch) > 0),
    target_branch text not null check (length(target_branch) > 0),
    head_sha text not null check (head_sha ~ '^[0-9a-f]{40}([0-9a-f]{24})?$'),
    state text not null default 'open' check (state in ('open', 'merged', 'declined')),
    merge_strategy text check (merge_strategy in ('merge', 'squash', 'fast_forward')),
    merge_sha text check (merge_sha ~ '^[0-9a-f]{40}([0-9a-f]{24})?$'),
    merged_by bigint references users (id) on delete set null,
    created_at timestamptz not null default now(),
    updated_at timestamptz not null default now(),
    merged_at timestamptz,
    closed_at timestamptz,
    check (source_branch <> target_branch),
    check ((state = 'merged') = (merged_at is not null)),
    check ((state = 'merged') = (merge_strategy is not null)),
    check ((state = 'merged') = (merge_sha is not null)),
    check (state = 'merged' or merged_by is null),
    check ((state = 'open') = (closed_at is null)),
    unique (repo_id, number),
    unique (repo_id, id)
);
create index pull_requests_repo_id_state_idx on pull_requests (repo_id, state);
create index pull_requests_author_id_idx on pull_requests (author_id) where author_id is not null;
create index pull_requests_merged_by_idx on pull_requests (merged_by) where merged_by is not null;
create unique index pull_requests_open_branches_key
    on pull_requests (repo_id, source_branch, target_branch) where state = 'open';

create table pr_comments (
    id bigint generated always as identity primary key,
    pr_id bigint not null references pull_requests (id) on delete cascade,
    parent_id bigint,
    author_id bigint references users (id) on delete set null,
    body text not null check (length(body) > 0),
    path text,
    line integer check (line > 0),
    side text check (side in ('old', 'new')),
    commit_sha text check (commit_sha ~ '^[0-9a-f]{40}([0-9a-f]{24})?$'),
    created_at timestamptz not null default now(),
    updated_at timestamptz not null default now(),
    check (num_nulls(path, line, side, commit_sha) in (0, 4)),
    unique (pr_id, id),
    foreign key (pr_id, parent_id) references pr_comments (pr_id, id) on delete cascade
);
create index pr_comments_pr_id_idx on pr_comments (pr_id);
create index pr_comments_parent_id_idx on pr_comments (pr_id, parent_id) where parent_id is not null;
create index pr_comments_author_id_idx on pr_comments (author_id) where author_id is not null;

create table pr_reviews (
    pr_id bigint not null references pull_requests (id) on delete cascade,
    reviewer_id bigint not null references users (id) on delete cascade,
    state text not null default 'pending' check (state in ('pending', 'approved', 'needs_work')),
    commit_sha text check (commit_sha ~ '^[0-9a-f]{40}([0-9a-f]{24})?$'),
    created_at timestamptz not null default now(),
    updated_at timestamptz not null default now(),
    primary key (pr_id, reviewer_id)
);
create index pr_reviews_reviewer_id_idx on pr_reviews (reviewer_id);

create table pr_tasks (
    id bigint generated always as identity primary key,
    pr_id bigint not null references pull_requests (id) on delete cascade,
    comment_id bigint,
    author_id bigint references users (id) on delete set null,
    body text not null check (length(body) > 0),
    state text not null default 'open' check (state in ('open', 'resolved')),
    resolved_by bigint references users (id) on delete set null,
    created_at timestamptz not null default now(),
    resolved_at timestamptz,
    check ((state = 'resolved') = (resolved_at is not null)),
    check (state = 'resolved' or resolved_by is null),
    foreign key (pr_id, comment_id) references pr_comments (pr_id, id) on delete cascade
);
create index pr_tasks_pr_id_idx on pr_tasks (pr_id);
create index pr_tasks_comment_id_idx on pr_tasks (pr_id, comment_id) where comment_id is not null;
create index pr_tasks_author_id_idx on pr_tasks (author_id) where author_id is not null;
create index pr_tasks_resolved_by_idx on pr_tasks (resolved_by) where resolved_by is not null;

create table branch_permissions (
    id bigint generated always as identity primary key,
    repo_id bigint not null references repos (id) on delete cascade,
    pattern text not null check (length(pattern) > 0),
    kind text not null check (kind in ('read_only', 'pull_request_only', 'no_rewrites', 'no_deletes')),
    created_at timestamptz not null default now(),
    unique (repo_id, pattern, kind)
);

create table branch_permission_exemptions (
    branch_permission_id bigint not null references branch_permissions (id) on delete cascade,
    user_id bigint not null references users (id) on delete cascade,
    primary key (branch_permission_id, user_id)
);
create index branch_permission_exemptions_user_id_idx on branch_permission_exemptions (user_id);

create table default_reviewers (
    id bigint generated always as identity primary key,
    repo_id bigint not null references repos (id) on delete cascade,
    source_pattern text not null default '*' check (length(source_pattern) > 0),
    target_pattern text not null check (length(target_pattern) > 0),
    required_approvals integer not null default 0 check (required_approvals >= 0),
    created_at timestamptz not null default now()
);
create index default_reviewers_repo_id_idx on default_reviewers (repo_id);

create table default_reviewer_users (
    default_reviewer_id bigint not null references default_reviewers (id) on delete cascade,
    user_id bigint not null references users (id) on delete cascade,
    primary key (default_reviewer_id, user_id)
);
create index default_reviewer_users_user_id_idx on default_reviewer_users (user_id);

create table pipelines (
    id bigint generated always as identity primary key,
    repo_id bigint not null references repos (id) on delete cascade,
    pr_id bigint,
    ref text not null check (ref like 'refs/%'),
    commit_sha text not null check (commit_sha ~ '^[0-9a-f]{40}([0-9a-f]{24})?$'),
    trigger text not null check (trigger in ('push', 'pull_request', 'manual')),
    status text not null default 'queued'
        check (status in ('queued', 'running', 'succeeded', 'failed', 'canceled')),
    created_at timestamptz not null default now(),
    started_at timestamptz,
    finished_at timestamptz,
    foreign key (repo_id, pr_id) references pull_requests (repo_id, id) on delete set null (pr_id)
);
create index pipelines_repo_id_commit_sha_idx on pipelines (repo_id, commit_sha);
create index pipelines_pr_id_idx on pipelines (repo_id, pr_id) where pr_id is not null;

create table jobs (
    id bigint generated always as identity primary key,
    pipeline_id bigint not null references pipelines (id) on delete cascade,
    name text not null check (length(name) between 1 and 100),
    image text not null check (length(image) > 0),
    script text not null,
    needs text[] not null default '{}',
    status text not null default 'pending'
        check (status in ('pending', 'queued', 'running', 'succeeded', 'failed', 'canceled', 'skipped')),
    runner text,
    attempt integer not null default 0 check (attempt >= 0),
    lease_expires_at timestamptz,
    exit_code integer,
    created_at timestamptz not null default now(),
    started_at timestamptz,
    finished_at timestamptz,
    check ((status = 'running') = (lease_expires_at is not null)),
    unique (pipeline_id, name)
);
create index jobs_queued_idx on jobs (id) where status = 'queued';
create index jobs_running_lease_idx on jobs (lease_expires_at) where status = 'running';

create table job_logs (
    id bigint generated always as identity primary key,
    job_id bigint not null references jobs (id) on delete cascade,
    seq integer not null check (seq >= 0),
    chunk text not null,
    created_at timestamptz not null default now(),
    unique (job_id, seq)
);

-- The secret is kept in plain text: it signs outgoing payloads (HMAC), so it
-- cannot be stored as a one-way hash like tokens are.
create table webhooks (
    id bigint generated always as identity primary key,
    repo_id bigint not null references repos (id) on delete cascade,
    url text not null check (url ~ '^https?://'),
    secret text not null,
    events text[] not null
        check (
            cardinality(events) > 0
            and events <@ array['push', 'pull_request', 'pull_request_review', 'pr_comment', 'issue', 'issue_comment', 'pipeline']
        ),
    active boolean not null default true,
    created_at timestamptz not null default now()
);
create index webhooks_repo_id_idx on webhooks (repo_id);
