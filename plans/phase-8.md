# Phase 8: platform

## Summary

Organizations own repositories the way Bitbucket DC projects do. An org member's role (owner, maintainer, developer, reporter) applies to every repo in the org. Teams inside an org grant a role on chosen repos, like Bitbucket groups. A user's role on a repo is the highest of: owning it, being a site admin, a collaborator role, an org role and any team grant. Repos send signed webhooks. Deploy keys give a machine SSH access to one repo. `/help/api` renders the OpenAPI spec. `/search` finds repos, issues, pull requests and code, and never shows what the viewer can't read. Remote images in markdown load through a signed same-origin proxy, so viewers' IPs never reach image hosts. Open PR pages show a banner when someone pushes.

0001 already holds `owners`, `orgs`, `org_members` and `webhooks`. No code reads or writes them. 0001 is merged, so `0008_platform.sql` adds the rest. Constraint swaps on `webhooks` are safe because nothing has written it.

**Access lives in one SQL function.** Today the `role!` macro in `db/src/repos.rs` resolves roles, and two queries copy it by hand: `repos::list_for_user` and `default_reviewers::conditions`. Two shapes were weighed. In Shape A, a Rust resolver loads every role source and computes the max. List queries (explore, search, dashboard) would then load everything and filter it, or copy the SQL. In Shape B, chosen, 0008 defines `repo_grant(repo, user)` (owner, collaborator, org, team) and `repo_role(repo, user)` (site admin, or else `repo_grant`). Every query calls one of them, in a lookup or a filter, and `core::access::permits` stays the only gate. `role!` and both copies go. Deploy keys are not users. They map to Reporter or Developer on their own repo and pass through the same `permits`.

```mermaid
flowchart TD
  R["API / git HTTP (PAT) / SSH user key"] --> F["repos::find → repo_role(repo, user)"]
  D["SSH deploy key"] --> DK{"key.repo_id = this repo?"}
  DK -->|no| NF["repository not found"]
  DK -->|"yes: read_only → Reporter, else Developer"| P
  F --> P{"core::access::permits(visibility, role, action)"}
  P -->|"no read"| NF
  P -->|"read, no write"| FB["403 / 'no write access'"]
  P -->|yes| OK[handler or git process]
  OK -->|receive-pack| PR["pre-receive: branch rules; deploy keys have no exemptions"]
  PR -->|refused| X[push rejected]
  PR --> PO["post-receive: PR heads, CI, enqueue push"]
  E["PR / issue / comment change, pipeline settle"] --> Q
  PO --> Q[("webhook_deliveries, in the same transaction as the change where there is one")]
  Q --> W["worker: claim with SKIP LOCKED, lease 60 s"]
  W --> G{"guard: resolve, every address allowed?"}
  G -->|no| FA["attempt failed: refused address"]
  G -->|yes| S["POST the checked IP, no redirects, 10 s, HMAC header"]
  S -->|2xx| OKD[succeeded, failures = 0]
  S -->|"error / non-2xx"| RT{"attempt < 6?"}
  FA --> RT
  RT -->|yes| BK["pending again after 10 s, 1 m, 5 m, 30 m, 2 h"] --> W
  RT -->|no| FL["failed; 10 failed in a row → hook disabled, pending deliveries failed"]
  M["markdown with a remote img"] --> RW["render: src = /api/v1/image?url=…&sig=HMAC"]
  RW --> IP["proxy: check sig, same guard with no allow-list, image/* only, ≤ 5 MiB"]
```

## Data shapes

```sql
-- 0008_platform.sql, additive
alter table repos add constraint repos_id_owner_key unique (id, owner_id);
create table teams (
    id bigint generated always as identity primary key,
    org_id bigint not null references orgs (id) on delete cascade,
    name text not null check (name ~ '^[a-z0-9][a-z0-9._-]{0,62}$'),
    description text not null default '' check (length(description) <= 500),
    created_at timestamptz not null default now(),
    unique (org_id, name), unique (id, org_id)
);
create table team_members (team_id bigint references teams on delete cascade,
    user_id bigint references users on delete cascade, primary key (team_id, user_id));
create table team_repos (                           -- the composite keys keep a grant inside its org
    team_id bigint not null, org_id bigint not null, repo_id bigint not null,
    role text not null check (role in ('reporter', 'developer', 'maintainer')),
    primary key (team_id, repo_id),
    foreign key (team_id, org_id) references teams (id, org_id) on delete cascade,
    foreign key (repo_id, org_id) references repos (id, owner_id) on delete cascade
);
-- repo_grant: max rank over repos.owner_id = user (owner), collaborators, org_members of
-- repos.owner_id, and team_repos joined to team_members. repo_role: 'owner' for is_admin, else repo_grant.
-- Both are `language sql stable` and return null for a null user.
create function repo_grant(repo bigint, viewer bigint) returns text ...;
create function repo_role(repo bigint, viewer bigint) returns text ...;
alter table ssh_keys alter column user_id drop not null,              -- deploy keys: one table,
    add column repo_id bigint references repos (id) on delete cascade, -- so the fingerprint index
    add column read_only boolean,                                      -- keeps user and deploy keys apart
    add constraint ssh_keys_holder_check
        check (num_nonnulls(user_id, repo_id) = 1 and (repo_id is null) = (read_only is null));
alter table webhooks
    drop constraint webhooks_events_check,
    add constraint webhooks_events_check check (cardinality(events) > 0
        and events <@ array['push', 'pull_request', 'issue', 'comment', 'pipeline']),
    add constraint webhooks_url_length check (length(url) <= 2048),
    add constraint webhooks_secret_length check (length(secret) between 16 and 256),
    add column failures integer not null default 0,
    add column disabled_reason text,
    add column updated_at timestamptz not null default now();
create table webhook_deliveries (
    id bigint generated always as identity primary key,
    webhook_id bigint not null references webhooks (id) on delete cascade,
    guid uuid not null unique default gen_random_uuid(),                 -- X-Kibotos-Delivery
    event text not null check (event in ('ping', 'push', 'pull_request', 'issue', 'comment', 'pipeline')),
    action text,
    payload jsonb not null,                                              -- snapshot; redelivery resends it
    status text not null default 'pending' check (status in ('pending', 'delivering', 'succeeded', 'failed')),
    attempts integer not null default 0 check (attempts between 0 and 6),
    next_attempt_at timestamptz not null default now(),
    lease_expires_at timestamptz,
    redelivery_of bigint references webhook_deliveries (id) on delete set null,
    request_headers jsonb, response_status integer, response_headers jsonb,
    response_body text, response_truncated boolean, error text, duration_ms integer,
    created_at timestamptz not null default now(), finished_at timestamptz,
    check ((status = 'delivering') = (lease_expires_at is not null)),
    check ((status in ('succeeded', 'failed')) = (finished_at is not null))
);
create index on webhook_deliveries (next_attempt_at) where status = 'pending';
create index on webhook_deliveries (lease_expires_at) where status = 'delivering';
create index on webhook_deliveries (webhook_id, id desc);
create table instance_keys (name text primary key check (name in ('image_proxy')),
    key bytea not null check (octet_length(key) = 32), created_at timestamptz not null default now());
alter table repos add column search tsvector generated always as
    (to_tsvector('simple'::regconfig, name || ' ' || description)) stored;
alter table issues add column search tsvector generated always as (setweight(to_tsvector('english'::regconfig, title), 'A')
    || setweight(to_tsvector('english'::regconfig, body), 'B')) stored;                -- pull_requests the same
create index on repos using gin (search);    -- and on issues, pull_requests; plus indexes on every new FK
```

```rust
// kibotos-core (pure)
// access.rs: Role reused for org roles; TeamRole = Role minus Owner (parse refuses owner).
// name.rs: validate_team (owner-name rules, no reserved list).
// webhook.rs
pub enum Event { Ping, Push, PullRequest, Issue, Comment, Pipeline }   // wire_enum!
pub enum Payload { Push { r#ref, before, after, head_commit: Option<CommitRef> }, PullRequest { action, pull }, ... }
// Payload: serde + ToSchema. Every payload carries repository {id, owner, name, full_name, visibility}
// and sender: {username} | {deploy_key: title} | null.
pub fn retry_after(attempt: u32) -> Option<Duration>;   // 1→10 s, 2→1 m, 3→5 m, 4→30 m, 5→2 h, 6→None
// outbound.rs
pub fn allowed(ip: IpAddr, allow: &[IpNet]) -> bool;   // canonicalises v4-mapped/NAT64; refuses loopback,
// private, link-local, CGNAT, unspecified, multicast, broadcast, documentation, reserved, ULA, unless allow-listed
// search.rs
pub struct Segment { pub text: String, pub hit: bool }
pub fn segments(marked: &str) -> Vec<Segment>;          // splits ts_headline output on U+E000/U+E001

// kibotos-db
// repos.rs: role! goes; find/list_visible/readers/members use repo_role; list_for_user uses repo_grant;
//   insert takes any owner id; transfer(conn, id, new_owner) deletes team_repos rows, then sets owner_id.
// orgs.rs: create (owners + orgs + owner member, one tx), owner(name, viewer) -> Owner {kind, …},
//   update, members, set_member/remove_member (lock the org row, 409 last_owner), for_user.
// teams.rs: create, list, get, update, delete, set/remove member, set/remove grant.
// ssh_keys.rs: enum Signer { User { key: i64, user: User }, Deploy { key: i64, repo_id: i64, read_only: bool } };
//   deploy_list/create/delete scoped by repo_id.
// webhooks.rs: CRUD; enqueue(conn, repo_id, Event, action, &Payload) inserts one row per active hook
//   subscribed to it; claim(limit); record(id, attempt outcome) reschedules, finishes, counts failures,
//   disables; deliveries(hook, page); delivery(id); redeliver; prune (finished > 30 days).
// pipelines.rs: settle enqueues `pipeline` when it moves a pipeline from unfinished to finished.
// search.rs: repos/issues/pulls(q, viewer, repo filter, page) -> (Vec<Hit>, counts), access filter before count.
// lib.rs: instance_key(pool, name): insert 32 random bytes on conflict do nothing, then select.

// kibotos-git: browse.rs  Store::grep(owner, name, sha, query) -> (Vec<Match {path, line, text}>, truncated)
// lib.rs  Store::rename(owner, name, new_owner)

// kibotos-server
// outbound.rs: Outbound { client } built with a guarded reqwest::dns::Resolve, Policy::none(), no_proxy(),
//   connect 5 s, total 10 s; check(url) refuses bad schemes, userinfo and IP literals (literals skip the resolver).
// webhook.rs: payload builders, sign (hmac-sha256), worker(db, outbound, stop), prune.
// api/{orgs,webhooks,deploy_keys,search,images}.rs; render.rs, web.rs, ssh.rs, hook.rs, pull.rs, main.rs, app.rs edits.
```

## HTTP contract

Under `/api/v1`. **V** = optional viewer, **S** = signed in, **Ro** = repo role at least o (M = Manage, maintainer+; D = Delete, owner), **Oo** = org role at least o. As before, a missing or unreadable repo, org-private team or hook answers 404, and writes need a `repo:write` token. Tags: `orgs`, `teams`, `webhooks`, `deploy-keys`, `search`, `images`.

| Method and path | Auth | Request | Success | Errors |
|---|---|---|---|---|
| `GET /owners/{name}` | V | | 200 `Owner {kind: user\|org, name, display_name, description, created_at, role\|null}` | 404 |
| `POST /orgs` | S | `{name, display_name?, description?}` | 201 `Org`; the creator is its owner | 409 `name_taken`, 422 `name` (rules, reserved) |
| `PATCH /orgs/{org}` | O owner | `{display_name?, description?}` | 200 `Org` | 403, 422 |
| `GET /user/orgs` | S | | 200 `[{org, role}]` | |
| `GET /orgs/{org}/members` | V | | 200 `OrgMember[] {username, display_name, role}` | 404 |
| `PUT /orgs/{org}/members/{username}` | O owner | `{role}` | 200 `OrgMember` | 404 user, 409 `last_owner` |
| `DELETE /orgs/{org}/members/{username}` | O owner, or self | | 204 | 409 `last_owner` |
| `GET /orgs/{org}/teams` | org or team member | | 200 `Team[] {name, description, members, repos}` | 404 |
| `POST /orgs/{org}/teams` | O owner | `{name, description?}` | 201 `Team` | 409 `team_exists`, 422 `name` |
| `GET\|PATCH\|DELETE /orgs/{org}/teams/{team}` | read: member; write: O owner | `{name?, description?}` | 200 `TeamDetail {…, members: Member[], repos: [{name, role}]}` / 204 | 409 `team_exists` |
| `PUT\|DELETE /orgs/{org}/teams/{team}/members/{username}` | O owner | | 200 `Member` / 204 | 404 user |
| `PUT\|DELETE /orgs/{org}/teams/{team}/repos/{repo}` | O owner | `{role}`: reporter, developer, maintainer | 200 / 204 | 404 repo not in org, 422 `role` |
| `POST /repos` | S; into an org: O maintainer | gains `owner?` | 201 `RepoDetail` | 403, 404 `owner` |
| `POST /repos/{owner}/{name}/transfer` | R D, and the target is you or an org where you are O maintainer | `{owner}` | 200 `RepoDetail`; team grants dropped, rest kept | 403, 404 `owner`, 409 `repo_exists` |
| `GET /repos/{owner}/{name}/members` | as before | | effective members from every source, each at their `repo_role` | |
| `GET /repos/{owner}/{name}/hooks` | R M | | 200 `Webhook[] {id, url, events, active, disabled_reason, failures, created_at, last_delivery}` | |
| `POST /repos/{owner}/{name}/hooks` | R M | `{url, events, secret?, active?}` | 201 `{webhook, secret}`; secret generated when omitted, shown once, never returned again | 422 `url` (scheme, userinfo, length, refused IP literal), `events`, `secret` |
| `PATCH\|DELETE …/hooks/{id}` | R M | `{url?, events?, secret?, active?}` | 200 `Webhook` / 204; `active: true` clears `failures` | 422 |
| `POST …/hooks/{id}/test` | R M | | 202 `DeliverySummary`, event `ping` | 409 `webhook_disabled` |
| `GET …/hooks/{id}/deliveries` | R M | `?page=` | 200 `{deliveries: DeliverySummary[], more}` | |
| `GET …/hooks/{id}/deliveries/{d}` | R M | | 200 `Delivery {…, request: {headers, body}, response: {status, headers, body, truncated}\|null, error}` | |
| `POST …/hooks/{id}/deliveries/{d}/redeliver` | R M | | 201 `DeliverySummary`, same payload, new guid | 409 `webhook_disabled` |
| `GET\|POST /repos/{owner}/{name}/keys` | R M | `{title, key, read_only = true}` | 200 `DeployKey[]` / 201 `DeployKey {id, title, algorithm, fingerprint, read_only, created_at, last_used_at}` | 409 `key_taken` (user or deploy key), 422 `key`, `title` |
| `DELETE /repos/{owner}/{name}/keys/{id}` | R M | | 204 | |
| `GET /search` | V | `?q=&type=repos\|issues\|pulls\|code&repo=owner/name&page=` | 200 `{type, counts: {repos, issues, pulls}, hits: Hit[], more, truncated}`; counts never include unreadable rows; `truncated` says code search stopped early | 422 `q` (1..256), `type`, `repo` (code needs one) |
| `GET /image` | none, signed | `?url=&sig=` | 200 image bytes, `Cache-Control: public, max-age=86400` | 403 `bad_signature`, 502 `upstream` (generic message) |

`Hit` is tagged by `type`: repo `{repo}`, issue and pull `{repo, number, title, state, snippet: Segment[]}`, code `{path, line, text}`. A webhook POST carries `Content-Type: application/json`, `User-Agent: kibotos-hookshot`, `X-Kibotos-Event`, `X-Kibotos-Delivery` (guid) and `X-Kibotos-Signature-256: sha256=<hex HMAC-SHA256(secret, body)>`.

## Decisions

| Area | Decision |
|---|---|
| Roles | Org roles reach every repo in the org at that role. Team grants stop at maintainer, so only org owners (and site admins) can delete org repos. Team members need not be org members: a team is how one repo is shared. Org members are listed publicly; teams only to org and team members. |
| Orgs | Any signed-in user creates one. A configurable switch waits until someone needs it. Users and orgs share `owners.name`, so `/acme` is one or the other, and `/[owner]` asks `/owners/{name}` which. The org row lock serialises member changes, so two owners can't demote each other to zero. Org deletion and org webhooks are deferred. |
| Transfer | One transaction: lock the repo row, delete its team grants, set `owner_id`, rename `data/repos/<old>/<name>.git` in `spawn_blocking`, then commit. If the commit fails, the rename is undone. Git processes already running keep their directory (rename keeps the inode), and hooks find the repo by id. Old URLs answer 404; no redirects. |
| Deploy keys | Same `ssh_keys` table, so one fingerprint can't be both kinds. SSH authenticates the key, then `start` refuses a different repo ("not found") and a push from a read-only key ("deploy key is read-only"). Pushes run the hook with `KIBOTOS_DEPLOY_KEY_ID` and no user id: branch rules apply with no exemptions, PR heads still refresh, and pipelines have no actor. Deploy keys never work over HTTP or the API. |
| Webhooks | Each change enqueues in its own transaction: PR open, update, merge, decline and reopen; issue open, close and reopen; comments; `settle`. Push is enqueued by post-receive, at least once and best effort, as CI is. The worker in `kibotos serve` polls every 1 s, claims 8 rows with `FOR UPDATE SKIP LOCKED` under a 60 s lease, and reads at most 16 KiB of each response. An expired lease counts as a failed attempt. Delivery is at least once; receivers dedupe on the guid. Payloads are capped at 256 KiB; push sends `head_commit` only. A delivery log keeps 30 days. |
| Signing | `hmac` + `sha2`. The secret is stored in plain text (0001 accepted this), is write-only over the API, and is 16 to 256 characters. |
| Outbound guard | One `Outbound` type serves webhooks and images. It resolves the host and refuses the request if any address is outside the policy (the refused address goes to the server log only; the stored error names just the host), then connects only to those checked addresses through a custom reqwest resolver. That defeats DNS rebinding. IP literals are checked before the request, since reqwest skips the resolver for them. Redirects off, proxies off, 5 s connect, 10 s total. `KIBOTOS_WEBHOOK_ALLOW` (CIDRs, empty by default) widens the policy for webhooks only. Images always get the strict policy. |
| Remote images | Both CSP and a proxy. `index.html` gets `img-src 'self' data:; connect-src 'self'; object-src 'none'; base-uri 'self'; frame-ancestors 'none'`, so the browser can't load a remote image even if one slips through. `render` rewrites remote `http(s)` `img` sources to `/api/v1/image?url=…&sig=…`, signed with HMAC under the `image_proxy` instance key. The proxy forwards no cookies and no Referer, accepts only a 200 with `image/*` up to 5 MiB, and serves with `nosniff`. SVG gets `Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; sandbox`, so README badges still work. |
| Search | Postgres FTS with `websearch_to_tsquery`: `simple` for repos, `english` for issue and PR titles (weight A) and bodies (weight B), ranked by `ts_rank` then recency, 20 per page. The `repo_role` filter runs before counts and `ts_headline`. Snippets come back as `Segment[]` marked with private-use characters, never HTML. |
| Code search | Per repo, on the default branch's head: `git -c core.quotePath=false grep -I -n -i -F --null --max-count=5 -e <q> <sha> --`, argument array only, under `history_slots`. Output is read one record at a time, keeping at most 500 characters of each line; killed after 5 s or at 100 hits, and the reply says `truncated` when either cut it short. A real index waits for demand. |
| OpenAPI page | `/help/api` fetches `/api/v1/openapi.json` and renders it in Svelte: tags, operations (method, path, summary, security, parameters, body, responses) and `$ref` schemas in `<details>`. No Swagger UI and no CDN, so the CSP holds. |
| PR banner | An open PR page fetches `GET /pulls/{n}` every 15 s while the tab is visible. When `head_sha` or `state` changes, it shows "New commits were pushed" or "This pull request was merged" with **Reload**. |

## Layout (disjoint files)

| Owner | Files |
|---|---|
| Backend | `crates/db/migrations/0008_platform.sql`; `crates/core/{Cargo.toml,src/{lib,access,name,webhook,outbound,search}.rs}`; `crates/db/src/{lib,repos,orgs,teams,ssh_keys,webhooks,search,pipelines,default_reviewers,pulls,issues}.rs`; `crates/git/src/{lib,browse}.rs`; `crates/server/src/{main,app,auth,ssh,hook,pull,render,web,outbound,webhook,error}.rs`; `crates/server/src/api/{mod,repos,orgs,webhooks,deploy_keys,search,images,issues,pulls,reviews,account}.rs`; `crates/server/tests/git.rs`; `Cargo.{toml,lock}`; `web/openapi.json` |
| Web | `web/src/**` (`types/api.ts` via `bun run gen:api`, aliases in `types/index.ts`), `web/e2e/**` |

The backend commits the contract first: wire types, stub handlers and `openapi.json`. Web routes: `orgs/new`; `[owner]/+page` (user or org; the org gets `OrgHeader` with tabs Repositories, Members, Teams and Settings); `orgs/[org]/{members,teams,teams/[team],settings}`; `new` (owner picker: you plus orgs where you are maintainer+); repo `settings/+page` (Transfer, in a danger box); `settings/webhooks`, `settings/webhooks/[id=integer]` (edit, deliveries with request and response, **Redeliver**, **Send test**); `settings/deploy-keys`; `search` (tabs with counts, plain lists, `Highlight` for segments); `help/api`. Edits: `Masthead` (search box; "New organization"), settings `+layout` nav, the PR `+layout` (banner), footer link to API docs.

## Tests and e2e journeys

Core: `allowed` over every refused range, v4-mapped and NAT64 forms and allow-list overrides; `retry_after`; `segments`; team name rules. DB (`#[sqlx::test]`): `repo_role` table test across owner, admin, collaborator, org role, team grant and the max of several; a team grant can't point outside its org; the last-owner guard under two concurrent demotions; transfer drops grants; one fingerprint can't be both kinds; enqueue picks only active subscribed hooks; claim under concurrency; backoff, disable after 10 and cancel of pending rows; `settle` enqueues once; search never counts unreadable rows. Server: every route's 2xx and errors; signature bytes against a fixed vector; the worker against a local receiver (it is refused without the allow-list); a resolver returning a private address is refused; redirects are not followed; the image proxy refuses a bad signature, a non-image and an oversize body; `render` rewrites remote images only. **One grant journey proves every earlier entry point:** carol gets developer through a team, then `auth::repo` (API read and issue create), git HTTP push, SSH push, `list_visible`, `list_for_user`, `readers` (mentions and assignees), `default_reviewers::conditions`, `members` and search all admit her. The grant is removed and each one refuses her again (`tests/git.rs` for HTTP and SSH; API tests for the rest).

Playwright Firefox, real pushes through `sandbox()`. `server.ts` sets `KIBOTOS_WEBHOOK_ALLOW=127.0.0.1/32` and starts a receiver on 127.0.0.1:38150.

| Journey (spec) | Proves |
|---|---|
| Alice creates org `acme`, repo `acme/app` (private) and team `devs` with write on `app`, and adds bob. Bob, no collaborator, pushes over HTTP. Alice removes the grant; bob's next push is refused and the repo page is not found. (`orgs.spec.ts`) | orgs, teams, grant and revocation |
| Alice adds a push hook with a secret, pushes, and the receiver gets the payload with a valid `X-Kibotos-Signature-256`. The deliveries page shows 200. **Redeliver** sends the same body with a new delivery id. A hook to `http://127.0.0.2:38151/` is refused with a loopback message. (`webhooks.spec.ts`) | signed delivery, log, redelivery, SSRF |
| A read-only deploy key clones over SSH. Its push is refused with "deploy key is read-only". Adding the same key as a user key fails with "already in use". (`git.spec.ts`) | deploy keys |
| Carol searches "zebra". She finds alice's public issue, the Issues count is 1, and the private issue never shows. Alice sees both. (`search.spec.ts`) | search access |
| A comment with `![x](http://127.0.0.1:38150/pixel.png)` renders with a `/api/v1/image` source. The browser makes no request to :38150, and the receiver logs no hit. (`issues.spec.ts`) | image privacy |
| Bob pushes to an open PR's branch, and alice's open page shows "New commits were pushed". (`pulls.spec.ts`) | banner |
| `/help/api` lists `create_repo` with its body schema, and no request leaves the origin. (`repos.spec.ts`) | OpenAPI page |

The lead then walks the same journeys in Firefox against the release build.

## What can go wrong

| Risk | Handling |
|---|---|
| A path forgets org or team access | One SQL function; `role!` and both hand copies are deleted; the grant journey covers every entry point. |
| A team grant on another org's repo | Composite foreign keys. Transfer deletes grants before it moves the repo. |
| Last owner removed, or owners demote each other | Org row lock, then count, then change: 409 `last_owner`. Accepted: deleting a user account can still orphan an org (no account deletion exists yet). |
| Transfer during a push | Repo row lock; rename keeps the open inode; hooks use the repo id. Accepted: an in-flight clone URL breaks at the next request. |
| SSRF via webhooks or images | Resolve, check every address, connect only to checked addresses; IP literals checked; no redirects or proxies; timeouts; strict policy for images; the allow-list is server config, for webhooks only. |
| Open image proxy | Only URLs that `render` signed are fetched. Size, type and time caps. Accepted: no server-side cache, so a popular image is fetched once per browser cache miss. |
| Script in proxied SVG | Sandbox CSP and `nosniff` on the proxy response. |
| Slow or hostile receivers | 10 s timeout, 16 KiB read, 8 in flight, backoff, auto-disable after 10 failures in a row. |
| Duplicate or lost deliveries | Transactional enqueue (except push), lease plus attempt count: at least once. Receivers dedupe on the guid. |
| Search leaks private repos | Access filter before count, rank and snippet. Code search runs `auth::repo` first. Accepted: response timing. |
| `git grep` exhaustion | Fixed strings, query ≤ 256, 5 s kill, 100 hits, each line capped, shared slots. |
| Deploy key escalation | Bound to one repo by id. Read-only is checked before `receive-pack` starts. No user identity, no branch exemptions, SSH only. |
| Secrets at rest | Webhook secrets are plain text (needed for HMAC). The instance key is in Postgres, so a database dump can forge image signatures, which reach only the guarded proxy. |

## Proof and rollback

Proof is the full gate, the e2e suite against `cargo build --release`, and the lead's Firefox walkthrough. Rollback deploys the phase 7 binary. 0008 only adds tables, functions, generated columns, indexes, a nullable `user_id` and checks that the never-written `webhooks` table meets. The old binary ignores all of them. Its inner join on users skips deploy keys, and it loses org and team access, which is the expected rollback.
