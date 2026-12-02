# Phase 7: CI

## Summary

A repo with `.kibotos-ci.yml` gets a pipeline when someone pushes a branch or opens or updates a pull request. A separate `kibotos-runner` process claims queued jobs, runs each job's script in a container, and streams its log to the job page as it runs. Commits, branches and pull requests show the pipeline's status. With **Require a passing pipeline** on, a PR merges only once the newest pipeline on each ref at its head commit succeeded, which is Bitbucket DC's "green build" check.

0001 already holds `pipelines`, `jobs` (status, `needs`, `attempt`, `lease_expires_at`, `exit_code`) and `job_logs (job_id, seq, chunk)`, and `repos.require_passing_ci`. No code touches them. Migration `0006_ci.sql` adds runner tokens and the few missing columns.

**The runner talks only to the server, never to Postgres.** The architecture diagram drew the runner writing to Postgres. That gives a host that runs untrusted code the database URL, which reaches every password hash and token. The runner has to call the server anyway to fetch the commit it builds. So it holds one revocable runner token and calls `/api/v1/runner/*`. The server runs the `FOR UPDATE SKIP LOCKED` claim and the `job_logs` insert plus `NOTIFY` for it. Postgres is still the only queue, and live logs still fan out across replicas. `architecture.md` changes in this commit to match.

Two shapes were weighed for job state. In Shape A, each job row owns its status, and a trigger fixes up the pipeline. In Shape B, chosen, the pipeline row lock guards every status change of its jobs. One pure function, `core::ci::advance`, decides which pending jobs queue or skip and what the pipeline's status is. Claim, finish, cancel and the lease reaper all call it under that lock, so no two paths can disagree.

```mermaid
flowchart TD
  P["push (HTTP/SSH)"] --> H["post-receive: at most 20 pushed branch heads; tags and deletes ignored"]
  O["POST /pulls, refresh moved head_sha"] --> E
  M["POST /pipelines (manual), /pipelines/n/retry"] --> E
  H --> E{".kibotos-ci.yml at sha (≤ 64 KiB)"}
  E -->|missing| N[no pipeline]
  E -->|"invalid, alias, cycle, need not selected"| CF["pipeline failed, config_errors [{line, column, path, message}], no jobs"]
  E -->|"no job's only matches"| N
  E -->|ok| I["push or PR: cancel queued pipelines on the ref for other commits; insert pipeline and jobs, dedup (repo, ref, sha) except manual and canceled"]
  I --> A["advance: jobs with no needs queued, rest pending"]
  R["runner: POST /runner/claim every poll"] --> C["server: lock pipeline FOR UPDATE SKIP LOCKED on oldest queued job; running, attempt+1, lease 60 s"]
  C --> S["GET /runner/jobs/id/source: git archive tar, prefix workspace/"]
  S --> X{"executor: docker (bollard) or process (opt-in)"}
  X -->|"output"| L["POST log {attempt, seq, text}: strip ANSI, cap 4 MiB then marker, insert, NOTIFY kibotos_jobs"]
  L --> SSE["server LISTEN → SSE to job page"]
  X -->|"exit 0 / non-zero / timeout / image or engine error"| F["POST finish {attempt, exit_code}: succeeded or failed"]
  F --> A2["advance: needs all succeeded → queued; a need failed or skipped → skipped; canceled → canceled"]
  K["Cancel (Write)"] --> A2
  K -.->|"heartbeat or log → 409 job_canceled"| KILL[runner kills container or process group]
  LE["reaper every 15 s and at claim: lease expired"] -->|"attempt 1"| RQ["queued again, marker line"]
  LE -->|"attempt 2"| FL["failed, marker line"] --> A2
  A2 --> PS["pipeline status: queued, running, succeeded, failed, canceled"]
  PS --> G["merge check ci: newest pipeline per ref at head_sha all succeeded"]
```

## Data shapes

```sql
-- 0006_ci.sql, additive; pipelines and jobs have never been written, so the new checks hold
create table runners (
    id bigint generated always as identity primary key,
    name text not null unique check (name ~ '^[a-z0-9][a-z0-9._-]{0,62}$'),
    token_hash bytea not null unique,                          -- sha256 of kbr_<43 base62>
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
    add column runner_id bigint references runners (id) on delete set null,   -- jobs.runner keeps the name
    add column log_bytes integer not null default 0 check (log_bytes >= 0);
create index jobs_runner_id_idx on jobs (runner_id) where runner_id is not null;
```

```rust
// kibotos-core: ci.rs (pure). Wire enums via wire_enum!, spelled as 0001's checks.
pub enum PipelineStatus { Queued, Running, Succeeded, Failed, Canceled }
pub enum JobStatus { Pending, Queued, Running, Succeeded, Failed, Canceled, Skipped }
pub enum Trigger { Push, PullRequest, Manual }
pub struct Config { pub jobs: Vec<JobSpec> }                       // file order
pub struct JobSpec { pub name: String, pub image: String, pub script: Vec<String>, pub needs: Vec<String>,
                     pub only: Only, pub env: BTreeMap<String, String>, pub timeout: Duration }
pub struct Only { pub branches: Vec<String>, pub pull_requests: bool }  // absent: ["**"], false
pub struct ConfigError { pub line: Option<u32>, pub column: Option<u32>, pub path: String, pub message: String }
pub enum On<'a> { Branch(&'a str), PullRequest }
pub fn parse(text: &str) -> Result<Config, Vec<ConfigError>>;        // saphyr MarkedYaml; up to 20 errors
pub fn select<'a>(config: &'a Config, on: On) -> Result<Vec<&'a JobSpec>, ConfigError>;
pub fn advance(jobs: &mut [(JobStatus, Vec<usize>)]) -> PipelineStatus;  // needs as indices; to a fixpoint
pub fn combine(newest_per_ref: &[PipelineStatus]) -> Option<PipelineStatus>; // badge and merge check
pub fn stages(needs: &[Vec<usize>]) -> Vec<u32>;                     // longest-path depth, for the DAG view
pub fn script(lines: &[String]) -> String;   // "set -e", then per line printf '$ %s\n' '<quoted>' and the line
pub fn clean(text: &str) -> String;          // drop CSI/OSC escapes and C0 controls except \n \t; lone \r → \n
// Runner protocol types (Claim, LogRequest, Finish, ...) live here too, serde + ToSchema, shared by server and runner.
// branch.rs: glob(pattern, branch) matches the whole branch name, sharing suffix_matches' segment DP.
// pull.rs: Rules gains passing_ci (#[serde(default)]); Facts gains ci: Option<(i64, PipelineStatus)>;
// Check gains Ci { pipeline: Option<i64>, status: Option<PipelineStatus> }, passed only when Succeeded.

// kibotos-db: pipelines.rs  create (dedup + supersede + advance, one tx), list, find, cancel, settle(conn, id),
//   at_commits(conn, repo, &[sha]) -> HashMap<sha, Badge>  (distinct on (commit_sha, ref) newest, then combine)
// jobs.rs  claim, heartbeat, append, finish, reap, log(after, limit); Error gains LeaseLost, JobCanceled
// runners.rs  create, list, delete (expires its leases first), authenticate(hash) bumping last_seen_at ≤ every 30 s
// kibotos-git: browse.rs  Store::archive(owner, name, sha) -> stdout of `git archive --format=tar --prefix=workspace/ <sha>`
// kibotos-server: ci.rs  enqueue(db, store, repo, Target), on_push, reaper task, Hub (one PgListener → broadcast)
```

Lock order is pipeline row, then job rows, for every status change. Claim takes `for update of p skip locked`, so two runners never take one pipeline's jobs at once. Heartbeat and log append touch only the job row, checked by `status = 'running' and runner_id = $me and attempt = $n`, so they never wait on a pipeline lock and can't deadlock with cancel.

## `.kibotos-ci.yml`

```yaml
jobs:
  build:
    image: alpine:3.22
    script: [./configure, make]
    timeout: 20m                      # 1m to 2h, default 30m
    env: {MODE: release}              # string values; KIBOTOS_* and CI reserved
    only: {branches: [main, "release/**"], pull_requests: true}
  test:
    image: alpine:3.22
    needs: [build]
    script: [make test]
```

Limits: 64 KiB file, 50 jobs, names `^[A-Za-z0-9][A-Za-z0-9._-]{0,62}$`, 200 script lines and 64 KiB per job, 50 env vars, 50 globs. Unknown keys, anchors and aliases are errors (no alias bombs). Errors read `line 9, column 13: jobs.test.needs[0]: unknown job "biuld"` and `jobs.a.needs: a → b → a is a cycle`. Without `only`, a job runs on every branch push and on no PR. The merge check reads any ref at the head commit, so a plain config still gates PRs through its branch pipeline, and nothing runs twice. A job that needs a job left out on this trigger fails the pipeline as a config error. Each job gets a fresh checkout without `.git`, plus `CI=true`, `KIBOTOS_REPO`, `KIBOTOS_REF`, `KIBOTOS_SHA`, `KIBOTOS_PIPELINE`, `KIBOTOS_JOB` and `KIBOTOS_PULL`.

## HTTP contract

Repo paths are under `/api/v1/repos/{owner}/{name}`, tag `pipelines`. **V** = optional viewer with Read, **W** = signed in with Write (token `repo:write`), **A** = site admin (session, or token with `admin`), **R** = `Authorization: Bearer kbr_…`. Every repo route answers 404 for a missing repo, pipeline or job, or one the viewer can't read. Runner routes answer 401 `unauthenticated` for a bad token and 404 for a job that is gone.

| Method and path | Auth | Request | Success | Errors |
|---|---|---|---|---|
| `GET /pipelines` | V | `?ref=&page=` | 200 `{pipelines: PipelineSummary[], more}`, newest first, 50 a page | 422 `page` |
| `POST /pipelines` | W | `{branch}` or `{pull}` | 201 `Pipeline`, trigger `manual` | 422 `branch`/`pull` (unknown, closed), `config` (no file, no job on this trigger) |
| `GET /pipelines/{id}` | V | | 200 `Pipeline` | |
| `POST /pipelines/{id}/cancel` | W | | 200 `Pipeline` | 409 `finished` |
| `POST /pipelines/{id}/retry` | W | | 201 `Pipeline`, a new manual pipeline for the same ref, sha and PR | 409 `not_finished` |
| `GET /jobs/{id}` | V | | 200 `Job` | |
| `GET /jobs/{id}/log` | V | `?after=-1&limit=1000` | 200 `{chunks: LogChunk[], status, more}` | 422 `after`, `limit` |
| `GET /jobs/{id}/log/stream` | V | `?after=` or `Last-Event-ID` | 200 `text/event-stream`: `chunk` (id = seq), then `status` and close once finished; keepalive 15 s | 503 `too_many_streams` |
| `PATCH` (the repo itself) | Manage | `merge_checks.passing_ci` | `merge_checks.passing_ci` | |
| `GET /commits`, `/commits/{sha}`, `/branches`, `/pulls/{n}` | as before | | entries gain `pipeline: Badge \| null`; `checks[]` gains `{kind: "ci", passed, pipeline, status}` | |
| `GET /api/v1/admin/runners` | A | | 200 `Runner[]` | 401, 403 |
| `POST /api/v1/admin/runners` | A | `{name}` | 201 `{runner, token}`, token shown once | 409 `runner_exists`, 422 `name` |
| `DELETE /api/v1/admin/runners/{id}` | A | | 204; its running jobs' leases expire now | |
| `POST /api/v1/runner/claim` | R | `{}` | 200 `Claim`, or 204 when nothing is queued | |
| `POST /api/v1/runner/jobs/{id}/heartbeat` | R | `{attempt}` | 200 `{lease_expires_at}` | 409 `lease_lost`, `job_canceled` |
| `POST /api/v1/runner/jobs/{id}/log` | R | `{attempt, seq, text}`, text ≤ 64 KiB | 200 `{truncated}`; a repeated seq is a no-op | 409 as above, 422 `text` |
| `POST /api/v1/runner/jobs/{id}/finish` | R | `{attempt, exit_code: number \| null}` | 204; repeating it is a no-op | 409 as above |
| `GET /api/v1/runner/jobs/{id}/source` | R | `?attempt=` | 200 `application/x-tar` | 409 as above |

```text
Badge            {id, status}                  newest pipeline per ref at the commit, combined
PipelineSummary  {id, status, ref, branch|null, pull|null, commit_sha, trigger: push|pull_request|manual,
                  actor|null, created_at, started_at|null, finished_at|null}
Pipeline         PipelineSummary & {config_errors: ConfigError[]|null, jobs: Job[], can: {cancel, retry}}
Job              {id, pipeline_id, name, status, image, needs: string[], stage, runner|null, attempt,
                  exit_code|null, timeout_secs, started_at|null, finished_at|null}
LogChunk         {seq, text}
Runner           {id, name, created_by|null, created_at, last_seen_at|null, running}
Claim            {job: {id, attempt, name, image, script, env, timeout_secs, next_seq}, repo: "owner/name",
                  pipeline: {id, ref, commit_sha, trigger, pull|null}, lease_expires_at}
```

## Decisions

| Area | Decision |
|---|---|
| Triggers | Post-receive calls `ci::on_push` after `update_pulls` and prints `remote: kibotos: pipeline #12 queued for main`. `pull::refresh` enqueues for `refs/pull/<n>/head` after a commit that moved `head_sha`, so creates, hook updates and catch-up on read share one seam. Enqueue errors are logged and never fail the push or read. **Run pipeline** (`POST /pipelines`) covers a lost enqueue. |
| Dedup and supersede | `(repo, ref, sha)` is unique except for manual runs and canceled pipelines (0007), so `insert … on conflict do nothing`, and a push back to a commit whose pipeline was superseded queues it again. A push or PR update moves the ref, so it cancels `queued` pipelines on the ref for any other commit, even when dedup inserts nothing. Running ones finish. Manual runs and retries cancel nothing: retrying an old commit leaves the head's pipeline alone. |
| Retry | Retry creates a new pipeline from the config at the same sha. Logs and statuses stay immutable, and the merge check reads the newest one. Jobs have no retry of their own. |
| Leases | Lease 60 s, heartbeat 5 s. An expired lease on attempt 1 queues the job again. On attempt 2 the job fails. Each case appends a marker line. Calls carry `attempt`, so a cut-off runner's late calls get 409 and it kills its job. |
| Cancel | Pending and queued jobs become `canceled` at once. Running jobs also become `canceled`, their lease is cleared, and the line `kibotos: canceled by alice` is appended. The runner learns within 5 s from heartbeat or log 409 `job_canceled`. |
| Merge check | `passing_ci` reads `pipelines::at_commits` for `head_sha` inside the merge transaction after the PR row lock. It fails with no pipeline, or when the newest on any ref isn't `succeeded`. The panel says "No pipeline has run on abc1234", "Pipeline #12 is running" or "Pipeline #12 failed", with a link. |
| Logs | The runner batches output every 250 ms or 16 KiB, cleans ANSI with `core::ci::clean` (holding back a split escape or UTF-8 sequence), and posts it in pieces of at most 64 KiB (invalid UTF-8 grows threefold) with consecutive `seq` from `next_seq`. The server cleans again, caps at 4 MiB with `kibotos: log truncated at 4 MiB`, and NOTIFYs in the insert transaction. |
| Live | `ci::Hub`: one `PgListener` on `kibotos_jobs` per server, fanned out on a `broadcast` channel. After a lag or reconnect, subscribers re-read. Each stream also re-reads every 10 s. Streams end when the job finishes or the server shuts down, so drain never waits on them. Each read re-checks the viewer's session or token and read access, and ends the stream once either is gone. 512 streams per server, at most 256 of them anonymous, and 16 per signed-in user or anonymous address. |
| Executors | `enum Executor { Docker, Process }`, chosen by `KIBOTOS_RUNNER_EXECUTOR` (default `docker`). Both get one stop token, fired by timeout or cancel, and return `Exit::{Code(i32), Stopped, Error(String)}`. Timeout covers the image pull. |
| Docker | bollard on `DOCKER_HOST`. Image pulled when missing. Container: no privileged mode, no binds or mounts, `no-new-privileges`, memory `KIBOTOS_RUNNER_MEMORY` (2 GiB), `KIBOTOS_RUNNER_CPUS` (2), pids 1024, default bridge network, labels `kibotos.runner=<6 bytes of sha256(token)>` and `kibotos.deadline=<unix time the job times out>`. The source tar is uploaded into the created container at `/`. Runs `sh -c <script>` in `/workspace` with stdout and stderr merged. Removed on every exit. At startup and every minute the runner removes containers carrying its label whose deadline has passed, so a second process on the same token never removes a live job's container. |
| Process | Opt-in. Warns on every start that jobs run as this user with no isolation. Fresh temp dir. `tar` unpacks the source, refusing paths that escape it. `sh -c` runs with `env_clear()` plus `PATH`, `LANG`, `HOME` and `TMPDIR` inside the temp dir, and the job vars. Own process group, and `killpg` on stop. The temp dir is removed after. Used for dev and Playwright. |
| Runner config | `KIBOTOS_SERVER_URL`, `KIBOTOS_RUNNER_TOKEN`, `KIBOTOS_RUNNER_CONCURRENCY` (2), `KIBOTOS_RUNNER_POLL_SECS` (5). `KIBOTOS_DATABASE_URL` and the `kibotos-db` dependency go. Retries server errors with backoff. Exits non-zero at startup on a server URL that isn't http(s) or a token that isn't `kbr_…`, and when the server refuses a claim (401: unknown or deleted token). SIGTERM stops claiming and waits for running jobs. A second SIGTERM stops them, and their leases expire. |
| Tokens | Runner tokens are `kbr_` plus 43 base62 characters, stored as SHA-256. They are created in **Admin › Runners** or by `kibotos runner-token create --name <n>`, which prints the token once and alone on stdout; logs go to stderr. They never authenticate as a user: `auth::authenticate` accepts only `kbt_`. |
| Docker tests | Run only with `KIBOTOS_TEST_DOCKER=1`, and print a skip line otherwise, so nothing on a dev machine touches the Docker socket. With it set, an engine that doesn't answer fails the test. The GitHub `rust` job sets it in a step running `cargo test -p kibotos-runner docker`. |

## Layout (disjoint files)

| Owner | Files |
|---|---|
| Backend | `crates/db/migrations/0006_ci.sql`; `crates/core/{Cargo.toml,src/{lib,ci,branch,pull}.rs}`; `crates/db/src/{lib,pipelines,jobs,runners,repos,pulls}.rs`; `crates/git/src/browse.rs`; `crates/server/src/{main,app,ci,hook,pull,auth,error}.rs`; `crates/server/src/api/{mod,pipelines,runner,runners,history,pulls,repos}.rs`; `crates/server/tests/git.rs`; `crates/runner/{Cargo.toml,src/{main,job,client,docker,process}.rs}`; `Cargo.{toml,lock}`; `.github/workflows/ci.yml`; `web/openapi.json` |
| Web | `web/src/**` (`types/api.ts` via `make api`, aliases in `types/index.ts`), `web/e2e/**` |

The backend commits the contract first: wire types, stub handlers and `openapi.json`. Web routes: `[owner]/[repo]/pipelines/+page` (Pagure-style list: badge, `#id`, branch or PR `#n`, short sha, trigger, actor, duration, age), `pipelines/[id=integer]/+page` (header with ref, commit, trigger, **Cancel** and **Retry**; a "Configuration error" list; jobs in stage columns), `pipelines/[id=integer]/jobs/[job=integer]/+page` (job header, live log), and `admin/runners/+page` (list, create with the token shown once, delete). New components: `PipelineStatus` (icon and word, optional link), `PipelineList`, `JobGraph` (stages from `stage`, needs listed under each job) and `JobLog` (EventSource from the last seq; auto-follows while scrolled to the bottom; **Jump to bottom** otherwise; closes after `status`). Edits: `Tabs` (Pipelines after Pull requests), `CommitList`, the commit page, the branches page, `PullHeader`, `MergePanel` (`ci` check text and link), settings **Merge checks** (**Require a passing pipeline**, noting it needs CI on the head), and `Masthead` (Runners link for admins). The pipeline page re-fetches every 2 s while unfinished.

## Tests and e2e journeys

Core: `parse` table tests (each limit, unknown key, alias, cycle with path, line and column), `select` by trigger, `advance` and `combine` over every status mix, `script` quoting, `clean` on split escapes. DB (`#[sqlx::test]`): two concurrent claims get different jobs; dedup and supersede; lease expiry re-queues once and then fails; a repeated append is a no-op; the 4 MiB cap writes one marker; cancel against a running job; cascades. Server: every route's 200, 401, 403, 404, 409 and 422; a runner token on user routes is anonymous; SSE replays from a seq and then follows a NOTIFY; the merge check blocks until the head is green; `tests/git.rs`: a real push enqueues a pipeline and prints its line. Runner: process executor exit codes, cleared env, timeout and cancel killing grandchildren; docker executor (gated): `/workspace` has the source, no `docker.sock`, the memory limit is visible, a timeout removes the container.

`web/e2e/ci.spec.ts`, Playwright Firefox. `server.ts` creates a runner token with the CLI and spawns `kibotos-runner` with `KIBOTOS_RUNNER_EXECUTOR=process`, poll 1 s, concurrency 4. Real pushes go through `sandbox()`.

| Journey | Proves |
|---|---|
| Alice pushes `main` with `build` (`echo start; sleep 3; echo end`) and `test` (needs build). The Pipelines tab lists it. The build log shows `start` while the job is Running, then `end`. Both jobs succeed, and the commit list and Branches show Succeeded. | trigger, DAG, runner, live log, badges |
| A push where `build` exits 1: the pipeline and build fail (exit code 1), `test` is Skipped, and the commit shows Failed. **Retry** makes a new pipeline. | failure, skip, retry |
| **Require a passing pipeline** on. Bob opens a PR from `feature` whose job fails. The panel shows "Pipeline #n failed" and **Merge** is disabled. Bob pushes a fix. The panel goes green after the new pipeline succeeds, and alice merges. | PR trigger, merge gate |
| A config with `needs: [biuld]` shows a failed pipeline with `line …: jobs.test.needs[0]: unknown job "biuld"`. | config errors |
| A job running `sleep 300` is canceled from its page. Within 10 s the job and pipeline read Canceled, and the next pipeline runs. | cancel, runner frees the slot |
| The site admin creates a runner in Admin › Runners, sees the token once, and deletes it. A non-admin gets 403 from the API and a not-found page. An outsider gets 404 on a private repo's pipelines and log stream. | runner tokens, privacy |

The lead then walks the same journeys in Firefox against the release build.

## What can go wrong

| Risk | Handling |
|---|---|
| Job escapes or hogs the host | Docker: no privileged mode, no mounts, `no-new-privileges`, memory, CPU and pids limits, timeout. Process executor: opt-in, warned at every start. Accepted: it isolates nothing, and same-user scripts can read the runner's token. |
| Runner host compromised | It holds a runner token, not database credentials. The token can claim jobs and read the source of jobs it claimed. It is revocable, admin-made and stored hashed. Accepted: any runner can run any repo's jobs. Per-repo runners are deferred. |
| Forged green status | Only runner tokens finish jobs, and only for a job they hold at the current attempt. Users can cancel, retry and run, never set a status. |
| Two runners on one job | Claim skip-locks the pipeline row. Attempt numbers fence a runner whose lease expired. Accepted: during a network split the old run can overlap the new one until its next heartbeat. |
| Deadlock | Status changes lock the pipeline row, then job rows. Append and heartbeat lock the job row only. |
| Runner or server dies | Leases expire, the job is re-queued once, then fails. The runner retries the server with backoff, and the 60 s lease survives a quick restart. |
| Config bombs | 64 KiB file, aliases refused, job, line and env caps, all checked before any insert. |
| Push floods | 20 branch pipelines per push, dedup, supersede. Accepted: the queue is FIFO across repos. |
| Log floods or injection | 64 KiB chunks, a 4 MiB per-job cap, ANSI and control characters stripped, rendered as Svelte text. |
| Lost NOTIFY | Re-read after a lag or reconnect, and every 10 s. |
| Stream exhaustion or slow drain | 512 streams per server, 256 anonymous, 16 per user or anonymous address; closed on job end, lost access and shutdown. Accepted: anonymous viewers behind one proxy share an address. |
| Dev machine's Docker socket | Untouched. Docker tests need `KIBOTOS_TEST_DOCKER=1`, which only GitHub CI sets. The e2e uses the process executor. |
| Accepted gaps | No `.git` in the checkout, no artifacts or caches between jobs, no private registry auth, no pipeline retention. All are in Deferred in `tasks/todo.md`, with per-repo runners and fair queueing. |

## Proof and rollback

Proof is the full gate, the gated docker test green on GitHub, `e2e/ci.spec.ts` against `cargo build --release`, and the lead's Firefox walkthrough. Rollback deploys the phase 6 binary. 0006 only adds a table, nullable or defaulted columns, checks that empty tables meet, and indexes. The old binary never reads them and ignores `require_passing_ci`.
