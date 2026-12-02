alter table issues add column closed_by bigint references users (id) on delete set null;
alter table issues add constraint issues_closed_by_check check (state = 'closed' or closed_by is null);
create index issues_closed_by_idx on issues (closed_by) where closed_by is not null;

create table issue_events (
    id bigint generated always as identity primary key,
    repo_id bigint not null,
    issue_id bigint not null,
    actor_id bigint references users (id) on delete set null,
    event jsonb not null,
    kind text not null generated always as (event ->> 'kind') stored
        check (kind in ('closed', 'reopened', 'labelled', 'unlabelled', 'assigned', 'unassigned',
                        'milestoned', 'title_changed', 'referenced')),
    source bigint generated always as ((event ->> 'source')::bigint) stored,
    created_at timestamptz not null default now(),
    check ((kind = 'referenced') = (source is not null)),
    foreign key (repo_id, issue_id) references issues (repo_id, id) on delete cascade
);
create index issue_events_issue_idx on issue_events (repo_id, issue_id, created_at);
create index issue_events_actor_id_idx on issue_events (actor_id) where actor_id is not null;
create unique index issue_events_reference_key on issue_events (issue_id, source) where kind = 'referenced';
