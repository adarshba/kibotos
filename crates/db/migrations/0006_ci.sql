-- pipelines and jobs have never been written, so the new checks hold on existing databases.
create table runners (
    id bigint generated always as identity primary key,
    name text not null unique check (name ~ '^[a-z0-9][a-z0-9._-]{0,62}$'),
    token_hash bytea not null unique,
    created_by bigint references users (id) on delete set null,
    created_at timestamptz not null default now(),
    last_seen_at timestamptz
);
create index runners_created_by_idx on runners (created_by) where created_by is not null;

alter table pipelines
    add column actor_id bigint references users (id) on delete set null,
    add column config_errors jsonb check (jsonb_typeof(config_errors) = 'array'),
    add constraint pipelines_config_check check (config_errors is null or status = 'failed'),
    add constraint pipelines_finished_check
        check ((status in ('succeeded', 'failed', 'canceled')) = (finished_at is not null));
create unique index pipelines_dedup_key on pipelines (repo_id, ref, commit_sha) where trigger <> 'manual';
create index pipelines_repo_idx on pipelines (repo_id, id desc);
create index pipelines_queued_ref_idx on pipelines (repo_id, ref) where status = 'queued';
create index pipelines_actor_id_idx on pipelines (actor_id) where actor_id is not null;

alter table jobs
    add column env jsonb not null default '{}' check (jsonb_typeof(env) = 'object'),
    add column timeout_secs integer not null default 1800 check (timeout_secs between 60 and 7200),
    add column runner_id bigint references runners (id) on delete set null,
    add column log_bytes integer not null default 0 check (log_bytes >= 0);
create index jobs_runner_id_idx on jobs (runner_id) where runner_id is not null;
