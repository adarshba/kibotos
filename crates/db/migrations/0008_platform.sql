-- webhooks has never been written, so its new checks hold on existing databases.
alter table repos add constraint repos_id_owner_key unique (id, owner_id);

create table teams (
    id bigint generated always as identity primary key,
    org_id bigint not null references orgs (id) on delete cascade,
    name text not null check (name ~ '^[a-z0-9][a-z0-9._-]{0,62}$' and name !~ '\.\.' and name !~ '\.(git|lock)$'),
    description text not null default '' check (length(description) <= 500),
    created_at timestamptz not null default now(),
    unique (org_id, name),
    unique (id, org_id)
);

create table team_members (
    team_id bigint not null references teams (id) on delete cascade,
    user_id bigint not null references users (id) on delete cascade,
    created_at timestamptz not null default now(),
    primary key (team_id, user_id)
);
create index team_members_user_id_idx on team_members (user_id);

-- The composite keys keep a grant inside its org: a repo that leaves the org must drop its grants first.
create table team_repos (
    team_id bigint not null,
    org_id bigint not null,
    repo_id bigint not null,
    role text not null check (role in ('reporter', 'developer', 'maintainer')),
    created_at timestamptz not null default now(),
    primary key (team_id, repo_id),
    foreign key (team_id, org_id) references teams (id, org_id) on delete cascade,
    foreign key (repo_id, org_id) references repos (id, owner_id) on delete cascade
);
create index team_repos_team_org_idx on team_repos (team_id, org_id);
create index team_repos_repo_org_idx on team_repos (repo_id, org_id);

create function repo_grant(repo bigint, viewer bigint) returns text
language sql stable as $$
    select (array['reporter', 'developer', 'maintainer', 'owner'])[max(rank)]
    from (
        select 4 as rank from repos r where r.id = repo and r.owner_id = viewer
        union all
        select array_position(array['reporter', 'developer', 'maintainer', 'owner'], c.role)
        from collaborators c where c.repo_id = repo and c.user_id = viewer
        union all
        select array_position(array['reporter', 'developer', 'maintainer', 'owner'], m.role)
        from repos r join org_members m on m.org_id = r.owner_id
        where r.id = repo and m.user_id = viewer
        union all
        select array_position(array['reporter', 'developer', 'maintainer', 'owner'], t.role)
        from team_repos t join team_members tm on tm.team_id = t.team_id
        where t.repo_id = repo and tm.user_id = viewer
    ) grants
$$;

create function repo_role(repo bigint, viewer bigint) returns text
language sql stable as $$
    select case
        when exists (select 1 from users u where u.id = viewer and u.is_admin) then 'owner'
        else repo_grant(repo, viewer)
    end
$$;

create function org_role(org bigint, viewer bigint) returns text
language sql stable as $$
    select case
        when exists (select 1 from users u where u.id = viewer and u.is_admin) then 'owner'
        else (select m.role from org_members m where m.org_id = org and m.user_id = viewer)
    end
$$;

alter table ssh_keys
    alter column user_id drop not null,
    add column repo_id bigint references repos (id) on delete cascade,
    add column read_only boolean,
    add constraint ssh_keys_holder_check
        check (num_nonnulls(user_id, repo_id) = 1 and (repo_id is null) = (read_only is null));
create index ssh_keys_repo_id_idx on ssh_keys (repo_id) where repo_id is not null;

alter table webhooks
    drop constraint webhooks_events_check,
    add constraint webhooks_events_check check (
        cardinality(events) > 0
        and events <@ array['push', 'pull_request', 'issue', 'comment', 'pipeline']
    ),
    add constraint webhooks_url_length check (length(url) <= 2048),
    add constraint webhooks_secret_length check (length(secret) between 16 and 256),
    add column failures integer not null default 0 check (failures >= 0),
    add column disabled_reason text,
    add column updated_at timestamptz not null default now();

create table webhook_deliveries (
    id bigint generated always as identity primary key,
    webhook_id bigint not null references webhooks (id) on delete cascade,
    guid uuid not null unique default gen_random_uuid(),
    event text not null check (event in ('ping', 'push', 'pull_request', 'issue', 'comment', 'pipeline')),
    action text,
    payload jsonb not null,
    status text not null default 'pending' check (status in ('pending', 'delivering', 'succeeded', 'failed')),
    attempts integer not null default 0 check (attempts between 0 and 6),
    next_attempt_at timestamptz not null default now(),
    lease_expires_at timestamptz,
    redelivery_of bigint references webhook_deliveries (id) on delete set null,
    request_headers jsonb,
    response_status integer,
    response_headers jsonb,
    response_body text,
    response_truncated boolean,
    error text,
    duration_ms integer,
    created_at timestamptz not null default now(),
    finished_at timestamptz,
    check ((status = 'delivering') = (lease_expires_at is not null)),
    check ((status in ('succeeded', 'failed')) = (finished_at is not null))
);
create index webhook_deliveries_pending_idx on webhook_deliveries (next_attempt_at) where status = 'pending';
create index webhook_deliveries_lease_idx on webhook_deliveries (lease_expires_at) where status = 'delivering';
create index webhook_deliveries_hook_idx on webhook_deliveries (webhook_id, id desc);
create index webhook_deliveries_redelivery_of_idx on webhook_deliveries (redelivery_of)
    where redelivery_of is not null;
create index webhook_deliveries_finished_idx on webhook_deliveries (finished_at) where finished_at is not null;

create table instance_keys (
    name text primary key check (name in ('image_proxy')),
    key bytea not null check (octet_length(key) = 32),
    created_at timestamptz not null default now()
);

alter table repos add column search tsvector
    generated always as (to_tsvector('simple'::regconfig, name || ' ' || description)) stored;
alter table issues add column search tsvector
    generated always as (setweight(to_tsvector('english'::regconfig, title), 'A')
        || setweight(to_tsvector('english'::regconfig, body), 'B')) stored;
alter table pull_requests add column search tsvector
    generated always as (setweight(to_tsvector('english'::regconfig, title), 'A')
        || setweight(to_tsvector('english'::regconfig, body), 'B')) stored;
create index repos_search_idx on repos using gin (search);
create index issues_search_idx on issues using gin (search);
create index pull_requests_search_idx on pull_requests using gin (search);
