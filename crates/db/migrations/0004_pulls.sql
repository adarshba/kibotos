alter table repos add column require_no_needs_work boolean not null default false;
alter table repos add constraint repos_required_approvals_max check (required_approvals <= 5);

alter table pull_requests
    add column draft boolean not null default false,
    add column base_sha text check (base_sha ~ '^[0-9a-f]{40}([0-9a-f]{24})?$'),
    add column merge_base_sha text check (merge_base_sha ~ '^[0-9a-f]{40}([0-9a-f]{24})?$'),
    add column mergeability text check (mergeability in ('clean', 'conflicted', 'unrelated')),
    add column conflicts text[] not null default '{}',
    add column ahead integer not null default 0 check (ahead >= 0),
    add constraint pull_requests_snapshot_check check ((base_sha is null) = (mergeability is null));
create index pull_requests_open_target_idx on pull_requests (repo_id, target_branch) where state = 'open';

create table pr_events (
    id bigint generated always as identity primary key,
    repo_id bigint not null,
    pr_id bigint not null,
    actor_id bigint references users (id) on delete set null,
    event jsonb not null,
    kind text not null generated always as (event ->> 'kind') stored
        check (kind in ('updated', 'reviewer_added', 'reviewer_removed', 'approved', 'unapproved', 'needs_work',
                        'merged', 'declined', 'reopened', 'retargeted', 'title_changed', 'referenced')),
    source bigint generated always as ((event ->> 'source')::bigint) stored,
    created_at timestamptz not null default now(),
    check ((kind = 'referenced') = (source is not null)),
    foreign key (repo_id, pr_id) references pull_requests (repo_id, id) on delete cascade
);
create index pr_events_pr_idx on pr_events (repo_id, pr_id, created_at);
create index pr_events_actor_id_idx on pr_events (actor_id) where actor_id is not null;
create unique index pr_events_reference_key on pr_events (pr_id, source) where kind = 'referenced';
