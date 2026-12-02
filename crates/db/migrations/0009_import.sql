create table import_jobs (
    id bigint generated always as identity primary key,
    base_url text not null check (base_url ~ '^https?://[^/@?#]+(/[^?#]*)?$' and length(base_url) <= 2048),
    project_key text not null check (project_key ~ '^[A-Za-z][A-Za-z0-9_]{0,127}$'),
    repo_slug text check (length(repo_slug) between 1 and 128),
    via text not null check (via in ('api', 'cli')),
    created_by bigint references users (id) on delete set null,
    status text not null default 'running'
        check (status in ('running', 'succeeded', 'failed', 'canceled', 'interrupted')),
    error text check (length(error) <= 2000),
    cancel_requested boolean not null default false,
    heartbeat_at timestamptz not null default now(),
    created_at timestamptz not null default now(),
    finished_at timestamptz,
    check ((status = 'running') = (finished_at is null)),
    check (status <> 'failed' or error is not null)
);
create unique index import_jobs_running_key on import_jobs (base_url, lower(project_key)) where status = 'running';
create index import_jobs_created_idx on import_jobs (id desc);
create index import_jobs_created_by_idx on import_jobs (created_by) where created_by is not null;

create table import_items (
    id bigint generated always as identity primary key,
    job_id bigint not null references import_jobs (id) on delete cascade,
    kind text not null check (kind in ('project', 'repo', 'git', 'merge_checks', 'permissions',
                                       'branch_permissions', 'default_reviewers', 'pull')),
    external_key text not null check (length(external_key) between 1 and 300),
    status text not null default 'pending'
        check (status in ('pending', 'imported', 'updated', 'unchanged', 'skipped', 'failed')),
    reason text check (length(reason) <= 2000),
    counts jsonb not null default '{}' check (jsonb_typeof(counts) = 'object'),
    target jsonb check (jsonb_typeof(target) = 'object'),
    updated_at timestamptz not null default now(),
    unique (job_id, kind, external_key),
    check (status not in ('skipped', 'failed') or reason is not null)
);

-- One table links many kinds, so it carries no foreign key; a link whose row is gone is re-created.
create table import_links (
    base_url text not null,
    kind text not null check (kind in ('project', 'repo', 'git', 'pull', 'comment', 'task', 'activity')),
    external_id text not null,
    local_id bigint not null,
    fingerprint bytea not null check (octet_length(fingerprint) = 32),
    synced_at timestamptz not null default now(),
    primary key (base_url, kind, external_id)
);
create index import_links_local_idx on import_links (kind, local_id);

alter table pull_requests add column external_author text check (length(external_author) between 1 and 255);
alter table pr_comments add column external_author text check (length(external_author) between 1 and 255);
alter table pr_tasks add column external_author text check (length(external_author) between 1 and 255);
alter table pr_events add column external_actor text check (length(external_actor) between 1 and 255);
