# Phase 9: Bitbucket DC importer

## Summary

A site admin points kibotos at a Bitbucket Data Center server with an access token and a project key. kibotos brings over the project as an org, its repos with every branch and tag, and their pull requests with comments, replies, inline comments, tasks, reviewers, approvals, merge checks, branch permissions and default reviewers. Matched users keep their authorship. Unmatched ones show as "Jane Citizen on Bitbucket". Original timestamps and PR numbers are kept. The same engine runs from the admin page (a background job in `kibotos serve`) and from `kibotos import bitbucket`. A re-run converges on Bitbucket and never duplicates, because every imported row is linked to its Bitbucket id.

Two shapes were weighed. In Shape A, a run stages everything (JSON plus a mirror) and then applies it in one transaction. A crash loses the run, a big project holds one huge transaction, and a re-run still needs a diff against what exists. In Shape B, chosen, each item (repo, git, permissions, one PR with its thread) is read from Bitbucket and applied in its own short transaction, keyed by `import_links`. A crash or cancel leaves finished items linked, so the next run skips or updates them. No staging state exists to go stale.

Sources: Atlassian's published OpenAPI specs for Bitbucket DC 10.0 and 8.0 (`dac-static.atlassian.com/server/bitbucket/{10.0,8.0}.swagger.v3.json`) and the 7.21 REST reference (`docs.atlassian.com/bitbucket-server/rest/7.21.0/bitbucket-rest.html`), fetched raw. No Bitbucket instance was contacted. Field names below are quoted from them. Items marked *inferred* are not in those documents, and the mock covers both readings.

```mermaid
flowchart TD
  A["POST /admin/imports or kibotos import bitbucket"] --> V{"url https (http only to loopback), no userinfo; project key; token 1..4096"}
  V -->|bad| E422[422 naming the field]
  V --> PF["preflight: GET /rest/api/1.0/application-properties, GET /projects/KEY"]
  PF -->|"401"| T401["422 token: Bitbucket rejected this token (401)"]
  PF -->|"403 / 404"| P4["422 project: token can't read KEY / no such project"]
  PF -->|"version < 7.0, unreachable"| E5["422 url / 502 bitbucket_unreachable"]
  PF --> J{"insert job; running job for (url, KEY)?"}
  J -->|yes| C409[409 import_running]
  J -->|no| R["202 job; engine task holds the token in memory only"]
  R --> PJ["project → org (create, or reuse an org of that name; a user of that name fails the project)"]
  PJ --> RP["per repo, its own items"]
  RP --> RL{"repo linked to this server?"}
  RL -->|"no, and kibotos already has owner/slug"| SK1["skipped: exists and was not imported"]
  RL -->|"no"| CR["create repo + link, one tx"]
  RL -->|yes| G
  CR --> G{"git: pushed in kibotos since last import?"}
  G -->|yes| SK2["git skipped: pushed to in kibotos since the last import"]
  G -->|no| F["git fetch --force --prune heads, tags, refs/pull-requests/*/from"]
  F -->|"over size or time"| GF["git failed: exceeds limit; PRs still imported"]
  F --> PM["merge checks, user permissions, branch permissions, default reviewers"]
  PM -->|"403 (needs REPO_ADMIN)"| SK3["skipped: token lacks repo admin"]
  PM --> PR["each PR: PR + activities pages, one tx under the PR row lock"]
  GF --> PR
  PR -->|"fingerprint unchanged"| UN[unchanged]
  PR -->|"row edited in kibotos since synced_at"| SK4["skipped: changed in kibotos"]
  PR -->|"open, from a fork"| DF["imported as declined, reason in report"]
  PR --> OK["imported / updated"]
  R -.->|"429"| RT["wait Retry-After (else 1,2,4… s), cap 60 s, 6 tries, then the item fails"]
  R -.->|"401 mid-run, cancel, shutdown"| ST["job failed / canceled / interrupted; finished items stay linked"]
```

## Data shapes

```sql
-- 0009_import.sql, additive
create table import_jobs (
    id bigint generated always as identity primary key,
    base_url text not null check (base_url ~ '^https?://[^/@?#]+(/[^?#]*)?$' and length(base_url) <= 2048), -- normalised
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
    external_key text not null,                   -- 'PRJ', 'PRJ/app', 'PRJ/app#12'
    status text not null default 'pending'
        check (status in ('pending', 'imported', 'updated', 'unchanged', 'skipped', 'failed')),
    reason text check (length(reason) <= 2000),   -- redacted before insert
    counts jsonb not null default '{}' check (jsonb_typeof(counts) = 'object'), -- comments, tasks, reviews, events
    path text,                                    -- '/prj/app/pulls/12'
    updated_at timestamptz not null default now(),
    unique (job_id, kind, external_key),
    check (status not in ('skipped', 'failed') or reason is not null)
);
create table import_links (                       -- no FK: one table links many; a missing row is re-created
    base_url text not null,
    kind text not null check (kind in ('project', 'repo', 'pull', 'comment', 'task', 'activity')),
    external_id text not null,                    -- Bitbucket id; a pull is '<repository id>/<pull id>'
    local_id bigint not null,
    fingerprint bytea not null check (octet_length(fingerprint) = 32), -- sha256 of the applied payload
    synced_at timestamptz not null default now(),
    primary key (base_url, kind, external_id)
);
create index import_links_local_idx on import_links (kind, local_id);
alter table pull_requests add column external_author text check (length(external_author) between 1 and 255);
alter table pr_comments add column external_author text check (length(external_author) between 1 and 255);
alter table pr_tasks add column external_author text check (length(external_author) between 1 and 255);
alter table pr_events add column external_actor text check (length(external_actor) between 1 and 255);
```

```rust
// kibotos-import (new lib crate; thiserror). Depends on core, db, git, reqwest, serde, sha2.
// bitbucket.rs: the client and wire types, parsed at the boundary.
pub struct Secret(String);        // no Serialize, Debug prints "***"; the header is marked sensitive
pub struct Client { http: reqwest::Client, base: Url, token: Secret }   // redirects off, 30 s per request
pub struct Page<T> { values: Vec<T>, is_last_page: bool, next_page_start: Option<u32>, start: u32, limit: u32 }
impl Client { pub async fn all<T: DeserializeOwned>(&self, path: &str, query: &[(&str, &str)]) -> Result<Vec<T>, Error>; }
// limit=100; follows nextPageStart; refuses a page whose nextPageStart <= start (PageLoop).
// Wire types (camelCase as documented): Properties {version}; Project {id, key, name, description, public, type};
// Repository {id, slug, name, description, public, archived, state, links.clone[{name, href}], origin};
// User {id?, name?, slug?, displayName?, emailAddress?, active?}  -- all optional: deleted users (inferred)
// PullRequest {id, version, title, description, state: OPEN|MERGED|DECLINED, draft, createdDate, updatedDate,
//   closedDate, author: Participant, reviewers: [Participant], participants: [Participant], fromRef, toRef};
// Ref {id, displayId, latestCommit, repository: Repository}; Participant {user, role, approved, status:
//   UNAPPROVED|NEEDS_WORK|APPROVED, lastReviewedCommit};
// Activity {id, createdDate, user, action, comment?, commentAction?, commentAnchor?, commit?}  -- unknown actions kept as Other
// Comment {id, text, author, createdDate, updatedDate, severity: NORMAL|BLOCKER, state: OPEN|RESOLVED,
//   resolvedDate?, resolver?, comments: [Comment], tasks: [LegacyTask]?, anchor?};
// Anchor {path, srcPath, line?, lineType: ADDED|CONTEXT|REMOVED, fileType: FROM|TO, fromHash, toHash, diffType};
// LegacyTask {id, text, state: OPEN|RESOLVED, author, createdDate}  (7.0-7.1; "Removed in 8.0", per the 8.0 spec);
// PermittedUser {user, permission}; RefRestriction {id, type, matcher {id, displayId, type.id}, users, groups, accessKeys};
// PullRequestCondition {sourceRefMatcher, targetRefMatcher, reviewers, reviewerGroups, requiredApprovals};
// PullRequestSettings {requiredApprovers {count, enabled}, requiredAllTasksComplete, requiredSuccessfulBuilds, requiredAllApprovers}
pub enum Error { Unauthorized, Forbidden(String), NotFound(String), RateLimited(String), Status(u16, String),
                 Http(String), Decode(String, String), PageLoop(String), Git(kibotos_git::Error), Db(kibotos_db::Error) }
// map.rs, pure and unit-tested: Bitbucket shapes in, kibotos shapes out.
pub enum Attribution { User(i64), External(String) }    // by email, then username; else displayName, name, "a deleted user"
pub fn role(permission: &str) -> Option<Role>;           // PROJECT_/REPO_ READ→reporter, WRITE→developer, ADMIN→maintainer
pub fn restriction(r: &RefRestriction) -> Result<(Matcher, Restriction), Skip>;  // ANY_REF→any, BRANCH refs/heads/x→branch x,
                                                         // PATTERN→pattern; MODEL_*, tag refs → Skip
pub fn thread(root: &Comment) -> Thread;                 // root + every descendant flattened to replies, oldest first;
                                                         // BLOCKER root → comment + one task; BLOCKER reply → task on root
pub fn anchor(a: &Anchor) -> Option<NewAnchor>;          // TO→new at toHash, FROM→old at fromHash; no line → general comment
pub fn strategy(parents: &[Sha], merge: &Sha, head: &Sha) -> Strategy; // = head → fast_forward; 2 parents → merge; else squash
pub fn fingerprint(value: &serde_json::Value) -> [u8; 32];
// engine.rs
pub struct Limits { pub git_timeout: Duration, pub max_repo_bytes: u64 }   // 30 min, 4 GiB defaults
pub struct Request { pub base: Url, pub project: String, pub repo: Option<String> }
pub async fn preflight(client: &Client, request: &Request) -> Result<Properties, Error>;
pub async fn run(db: PgPool, store: Store, client: Client, job: i64, request: Request, limits: Limits, stop: CancellationToken);
// mock.rs (feature "mock"): axum server over fixtures/*.json plus fixture git repos built with fixed dates,
// served by `git upload-pack --stateless-rpc`; checks the bearer token; switches for page size, 429, slow git.

// kibotos-git: import.rs
impl Store {
    pub async fn mirror(&self, owner: &str, name: &str, url: &Url, token: &str, limits: &Limits) -> Result<(), Error>;
    // git -c core.hooksPath=/dev/null -c http.followRedirects=false -c credential.helper= -c protocol.allow=never
    //   -c protocol.https.allow=always [-c protocol.http.allow=always for loopback] --git-dir <bare> fetch
    //   --no-write-fetch-head --force --prune <url> +refs/heads/*:refs/heads/* +refs/tags/*:refs/tags/*
    //   +refs/pull-requests/*/from:refs/import/pull/*      (prototyped on git 2.56: /merge refs excluded)
    // env_clear, PATH, HOME=<empty temp>, GIT_TERMINAL_PROMPT=0, GIT_CONFIG_NOSYSTEM=1,
    // GIT_CONFIG_COUNT=1, GIT_CONFIG_KEY_0=http.extraHeader, GIT_CONFIG_VALUE_0="Authorization: Bearer …";
    // objects/ size polled every 2 s; killed over max_repo_bytes or git_timeout.
    pub async fn pin_pulls(&self, owner: &str, name: &str, pins: &[(i64, i64)]) -> Result<(), Error>; // bb id → number:
    // refs/pull/<n>/head from refs/import/pull/<id> (else head_sha if present), then every refs/import/* deleted
    pub async fn parents(&self, owner: &str, name: &str, sha: &Sha) -> Result<Option<Vec<Sha>>, Error>; // None: missing
}
// kibotos-db: imports.rs (jobs, items, links, heartbeat, reap; upsert_pull, upsert_comment, upsert_task,
// set_reviews, insert_event: raw inserts with given timestamps, no webhooks, CI or reference events).
// pulls.rs, reviews.rs: selects gain external_author / external_actor.
// kibotos-server: import.rs (spawn on a TaskTracker, reaper every 60 s: running with heartbeat > 2 min old →
// interrupted), api/imports.rs, main.rs (`import bitbucket`, `--import-git-timeout`, `--import-max-repo-bytes`).
```

## HTTP contract

Under `/api/v1`, tag `imports`. **Admin** = the existing `auth::Admin` extractor (site admin; a token needs the `admin` scope). Non-admins get 403, anonymous 401. No response, error or log line carries the token.

| Method and path | Auth | Request | Success | Errors |
|---|---|---|---|---|
| `GET /admin/imports` | Admin | `?page=` | 200 `{imports: ImportJob[], more}`, newest first, 25 a page | 422 `page` |
| `POST /admin/imports` | Admin | `{url, token, project, repo?}` | 202 `ImportJob` after a passing preflight | 422 `url` (scheme, userinfo, query, http off loopback, Bitbucket < 7.0), `token` (empty, > 4096, whitespace, rejected 401), `project` (format, personal `~` key, 403, 404), `repo` (404); 409 `import_running`; 502 `bitbucket_unreachable` (generic message) |
| `GET /admin/imports/{id}` | Admin | `?status=&page=` | 200 `ImportDetail {job: ImportJob, counts: {pending, imported, updated, unchanged, skipped, failed}, items: ImportItem[], more}`, 100 a page | 404, 422 `status` |
| `POST /admin/imports/{id}/cancel` | Admin | | 202 `ImportJob`; the engine stops after the current item | 404, 409 `not_running` |
| `GET /repos/{owner}/{name}/pulls…` | as before | | `PullSummary`, `Comment`, `Task` gain `external_author: string\|null`; activity `Item` events gain `external_actor: string\|null` | |

```text
ImportJob   {id, url, project, repo|null, via: api|cli, status: running|succeeded|failed|canceled|interrupted,
             error|null, created_by|null, created_at, finished_at|null, progress: {done, total}}
ImportItem  {kind, key, status, reason|null, counts: {comments?, tasks?, reviews?, events?}, target|null, updated_at}
ItemTarget  {page: org, org} | {page: repo|settings, owner, repo} | {page: pull, owner, repo, number}
```

CLI: `kibotos import bitbucket --url <u> --token-file <f> --project KEY [--repo slug]` with `--database-url` and `--data-dir`. It refuses a token file readable by group or others, runs the same preflight and engine in-process, writes the same job rows (`via: cli`, visible in the UI), prints progress to stderr and the report table to stdout, and exits 0 when the job succeeded and no item failed, otherwise 1.

## Decisions

| Area | Decision |
|---|---|
| Token | Memory only, for the job's life. No column holds it, so a restart leaves the job `interrupted` and the admin re-runs with the token, which an idempotent run makes cheap. Encryption at rest was rejected: the key would sit beside the data. HTTP gets it as a sensitive header, git through `GIT_CONFIG_*` env (not argv, so `ps` can't show it). Every stored reason and error passes `redact`, which replaces the token's text. A Bitbucket error body is redacted before it is cut to 200 chars, and git's stderr also hides a token cut short at its end, so no prefix survives a cut. The form's field is `type=password` and is cleared after submit. |
| Where it talks | Admin-only, so the private-address guard (phase 8) does not apply: Bitbucket is usually internal. Redirects are off for HTTP and git. A clone URL from `links.clone[name=http]` must share the base URL's origin, and its userinfo is stripped, so the token never goes to another host. The preflight reads one repo's clone link and refuses the `url` with the origin Bitbucket advertises, so a second address of the same server never creates repos that can't fetch. It tries each call once with a 10 s connect timeout, so a wrong host fails in seconds; the run keeps its retries. |
| Users | Matched by `slug` (else `name`) against user names, never by email: kibotos doesn't verify addresses, so any user could claim another's grants and PRs by typing their email into the profile. No accounts are created. Disabled accounts were rejected because `users.password_hash` is required, names share the owner namespace, and deleted Bitbucket users have no email. Unmatched authors fill `external_author`, and the UI shows "Name on Bitbucket" without a link. Matching runs again on every run, so a user who signs up later gets their PRs on the next run. |
| Projects and permissions | Project → org `lower(key)`, display name `name`, description `description`. An existing org of that name is reused, and a user of that name fails the project. `PROJECT_*` permissions → org roles, `REPO_*` → collaborators (READ reporter, WRITE developer, ADMIN maintainer), matched users only. Group grants, `reviewerGroups`, restriction `groups` and `accessKeys` are skipped and each is listed in the report. Dropping an exemption only makes a rule stricter. Personal projects (`~user`) are refused. |
| Repos | `slug` → name. A slug that fails kibotos' name rules, a repo whose `state` isn't `AVAILABLE`, and an existing kibotos repo the import didn't create are skipped with a reason. Visibility is public if the repo or project is `public`. Archived repos are imported, and the report notes it. |
| Git | `fetch` straight into the bare repo. Fetch runs no receive hooks, so there are no branch rules, CI, webhooks or `pushed_at` (`core.hooksPath=/dev/null` makes that deliberate). Heads and tags are forced and pruned, so a re-run matches Bitbucket, unless they changed in kibotos since the last fetch. A `git` link holds a fingerprint of every branch and tag tip as the fetch left them; any difference (a push, a web merge, a file edit) skips git, so post-cutover work is never overwritten. Before the first successful fetch, a kibotos push (`pushed_at`) skips it. Fetch checks objects with `transfer.fsckObjects`, the push policy, so the store never holds what a push would refuse. `refs/pull-requests/*` never become branches. `/from` heads land in `refs/import/pull/*` and are pinned to `refs/pull/<n>/head`, then deleted. A skipped PR is not pinned, and without a fetched head a pin only creates a missing ref, so a PR head moved in kibotos stays. |
| Merge checks and rules | `requiredApprovers.count` → `required_approvals`, capped at 5 with a note. `requiredAllTasksComplete` → `require_resolved_tasks`. `requiredSuccessfulBuilds` and `requiredAllApprovers` are skipped with a note. Restriction `type` (`read-only`, `no-deletes`, `fast-forward-only`, `pull-request-only`) maps one-to-one to phase 6 kinds. Project-level restrictions and conditions (`/projects/KEY/restrictions`, `/conditions`) are copied into each repo, since kibotos has repo rules only. Each run replaces the repo's rule set with the mapped set, in one transaction. |
| PR numbers | A PR keeps Bitbucket's `id` when that number is free in the repo. Otherwise it takes `next_number`, and the report says "PR 12 imported as #40". The link is found first on re-runs. `next_number` is raised past the highest imported number under the repo row lock. |
| PR state | `OPEN`, `MERGED`, `DECLINED` map to open, merged, declined. `createdDate`, `updatedDate` and `closedDate` (epoch ms) fill `created_at`, `updated_at`, `merged_at` and `closed_at`. `draft` is kept. `head_sha` = `fromRef.latestCommit`. The merge commit is the `MERGED` activity's `commit.id` when present (*inferred*; not in the spec). Otherwise it is the first commit on the target's first-parent history with `head` as a parent, or `head` itself when it is an ancestor of the target. If neither is found, `head` is used and the report says so. Strategy comes from `map::strategy`. A closed PR gets a snapshot when both commits exist, so its Files tab works. |
| Fork PRs | `fromRef.repository.id` ≠ the repo: source is stored as `PROJECT/repo:branch`, and the head is pinned from `refs/pull-requests/<id>/from`, which lives in the target repo (*inferred*). Merged and declined fork PRs keep their state. Open ones become declined at `updatedDate`, because kibotos PRs can't come from another repo. The report gives the reason, and reopen refuses with the existing `source` error. |
| Threads | Comments come from `COMMENTED` activities (`comment` with nested `comments`). The `/comments` endpoint is per `path`, so it can't list a PR. Replies of any depth are flattened under their root, oldest first. A `BLOCKER` root becomes a comment plus one task. A `BLOCKER` reply becomes a task on the root, open or resolved per `state`, with `resolvedDate`. On servers before 7.2 (`application-properties.version`), legacy `comment.tasks` are read instead. Anchors: `fileType` TO → side new at `toHash`, FROM → side old at `fromHash`, so lines on removed code land on the old side. If that commit is missing, or there is no `line` (file comment), the comment is imported unanchored with `path:line` as a first line. Phase 5's `place` marks moved lines outdated. |
| Reviews and events | `reviewers` and approving `participants` (not the author) with matched users → `pr_reviews` (`APPROVED`→approved, `NEEDS_WORK`→needs_work, `UNAPPROVED`→pending, `lastReviewedCommit`), dated by their latest review activity. Activities `APPROVED`, `UNAPPROVED`, `REVIEWED`, `MERGED`, `DECLINED` and `REOPENED` become `pr_events` with `createdDate`, and `external_actor` when unmatched, so unmatched approvals still show in the timeline. Other actions are counted and dropped. |
| Re-runs | Each item compares its payload's `fingerprint` with the link. Same → `unchanged`, nothing written. Different and the kibotos row untouched since `synced_at` → `updated`. A row edited in kibotos → `skipped`; for a repo that means its description or visibility differs from what the import last wrote. Rule and reviewer lists compare as sets. Rows gone from Bitbucket are kept, never deleted, and counted. A link whose row was deleted in kibotos is re-created. |
| Limits and errors | 401 anywhere fails the job ("Bitbucket rejected the token (401)"). 403 or 404 on a whole project fails it. On an optional endpoint (permissions, restrictions, settings need `REPO_ADMIN`), it skips that item. 429: `Retry-After` seconds when sent (the rate-limit page documents only the 429, so the header is *inferred*), else 1, 2, 4 … s, capped at 60 s, 6 tries. 5xx: 3 tries. Git over `--import-max-repo-bytes` or `--import-git-timeout` fails the git item with that limit's name and flag. Cancel and shutdown stop between items. |
| Progress | `import_items` are inserted as `pending` when a repo's PR list is read, so `progress` = finished / total. The job page polls `GET /admin/imports/{id}` every 2 s while it is running, the pipelines page pattern. SSE adds nothing at this rate. One running job per `(url, project)` by unique index. Different projects run in parallel. Git fetches take a `git_slots` permit. |

## Layout (disjoint files)

| Owner | Files |
|---|---|
| Backend | `crates/db/migrations/0009_import.sql`; `crates/import/**` (`Cargo.toml`, `src/{lib,bitbucket,map,engine,mock}.rs`, `examples/mock_bitbucket.rs`, `fixtures/*.json`, `tests/import.rs`); `crates/db/src/{lib,imports,pulls,reviews}.rs`; `crates/git/src/{lib,import}.rs`; `crates/server/{Cargo.toml,src/{main,app,import,error}.rs,src/api/{mod,imports,pulls,reviews}.rs}`; `Cargo.{toml,lock}`; `Makefile` (builds the mock for e2e); `web/openapi.json` |
| Web | `web/src/**` (`types/api.ts` via `bun run gen:api`, aliases in `types/index.ts`), `web/e2e/**` (`server.ts` starts `target/release/examples/mock_bitbucket` on 127.0.0.1:38160) |

The backend commits the contract first: wire types, stub handlers and `openapi.json`. Web routes: `admin/+layout` (tabs Runners, Imports), `admin/imports/+page` (form: URL, token, project key, optional repo; plain job list with status, project, who, when; **Run again** prefills everything but the token), `admin/imports/[id=integer]/+page` (status, error, progress bar, counts as filter tabs, plain item list with reason and link, **Cancel**). New `Attribution.svelte` (`author` or "`external` on Bitbucket") replaces the author line in `PullList`, `PullHeader`, `CommentThread`, `Timeline` and task rows. `Masthead` admin menu gains Imports.

## Tests and e2e journeys

Map (unit): `role`, `restriction` per matcher and type, `thread` flattening with blockers at every depth, `anchor` per `fileType`/`lineType`, `strategy`, `redact`. Client against the mock: paging with a page size of 2 across every list, a `nextPageStart` loop, 429 with and without `Retry-After`, 5xx retry, 401, 403. Git (clean `HOME`): mirror brings every branch and tag but no `refs/pull-requests`. Pins survive a deleted source branch. A tiny `max_repo_bytes` and a 1 s timeout each fail with their message. A second mirror after a kibotos push is skipped. Engine (`#[sqlx::test]` + mock): the project imports with authors, timestamps and numbers. A second run writes nothing (row counts and `updated_at` equal, every item `unchanged`). An edited Bitbucket comment updates it. A kibotos-edited PR is skipped. A taken number remaps. The deleted user, the merged PR with its source removed, the renamed branch, the open fork PR, 3 pages of activities, nested replies, the inline comment on a removed line and the 7.1 legacy tasks all land as decided. No row in any table, no item reason and no captured log line contains the token.

Playwright Firefox, `import.spec.ts`, the mock serving project `PRJ` (repos `app` and `lib`, 3 PRs, users alice and bob matched, jane unmatched):

| Journey | Proves |
|---|---|
| The admin submits the form. The job page moves to Succeeded with counts, and the report lists the skipped group grant and the declined fork PR with reasons. | admin job, progress, report |
| `/prj/app/pulls` lists the PRs with their Bitbucket numbers, states and authors (alice linked, "Jane Citizen on Bitbucket" plain), and `<time datetime>` equal to the fixture dates. PR #1 shows the reply thread, the inline comment, an open task and bob's approval. Branches and tags match, and a clone has the full history and no `pull-requests` refs. | mapping as users see it |
| **Run again** with the token: every item is unchanged, and list counts are the same. | idempotent re-run |
| A wrong token shows "Bitbucket rejected this token (401)" under the token field, and no job is listed. | clear 401 |
| Every response body and page HTML from these journeys is collected, and none contains the token. bob (not admin) gets 403 from the API and "not found" at `/admin/imports`. | token secrecy, admin-only |

The lead then walks the same journeys in Firefox against the release build.

## What can go wrong

| Risk | Handling |
|---|---|
| Token leaks via API, logs, reports, `ps` or another host | Never stored or serialised; redacted strings; env, not argv; no redirects; clone origin must equal the base URL; https except loopback. |
| Import clobbers work done in kibotos | Repos it didn't create are skipped. Git is skipped once any branch or tag moved in kibotos. Rows edited in kibotos are skipped. Nothing is ever deleted. |
| Duplicates on re-run or after a crash | Each item is one transaction that writes the row and its link together. Links are keyed by Bitbucket id. Fingerprints make a repeat a no-op. |
| Two jobs on one project, or a job plus the CLI | Unique running index → 409. Stale running jobs (heartbeat > 2 min) are reaped to `interrupted`. |
| Import races a user on the same PR | The upsert takes the PR row lock that `refresh` and merge take. Accepted: a push during the first git fetch of a new repo, which nobody can reach yet. |
| Import triggers side effects | Raw upserts in `db::imports`: no webhooks, CI, mention or reference events. Fetch runs no hooks. |
| Hostile or huge payloads | Serde types bound what is read. Titles over 255 chars are cut with a note. Bodies keep the existing checks. Page loops are refused. Git is bounded by size and time. |
| A user takes a Bitbucket user's grants | Users match by name only, never by unverified email. Accepted: with `--signup open`, whoever signs up first under an unclaimed Bitbucket name gets that name's grants, as with any name on kibotos. |
| Accepted: attachments, mentions, group grants | Bitbucket `attachment:` links and `@"user"` mentions stay as text. Groups are reported, not mapped to teams. Recorded as deferred in `tasks/todo.md`. |

## Proof and rollback

Proof is the full gate, the e2e suite against `cargo build --release`, and the lead's Firefox walkthrough. Rollback deploys the phase 8 binary. 0009 adds three tables and four nullable columns, which the old binary ignores. Imported orgs, repos and PRs are ordinary rows it already reads.
