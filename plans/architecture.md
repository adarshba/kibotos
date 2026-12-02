# kibotos architecture

kibotos is a self-hosted replacement for Bitbucket Data Center. It runs as one Rust binary, `kibotos`, which serves the web UI, the JSON API, git over HTTP and SSH, and the git hooks. A second binary, `kibotos-runner`, runs CI jobs in containers. PostgreSQL holds metadata. Bare git repositories on disk hold code. The UI is SvelteKit, built with Bun at build time and embedded in the binary, so production runs no JS runtime.

```mermaid
flowchart LR
  B[Browser] -->|HTTPS /, /api/v1| S[kibotos server]
  G[git client] -->|smart HTTP + PAT| S
  G -->|SSH :2222 + key| S
  S -->|spawn git upload-pack / receive-pack| R[(data/repos/owner/name.git)]
  R -->|pre-receive: kibotos hook| P{branch rules OK?}
  P -->|no| X[push rejected with reason]
  P -->|yes| U[refs updated]
  U -->|post-receive: kibotos hook| Q[(Postgres: pipelines, jobs)]
  S <-->|sqlx| Q
  W[kibotos-runner] -->|runner API + runner token: claim, heartbeat, log, finish, source tar| S
  S -->|claim FOR UPDATE SKIP LOCKED, job_logs + NOTIFY| Q
  W -->|bollard| C[Podman/Docker container]
  Q -->|LISTEN/NOTIFY| S -->|SSE live log| B
  W -->|job fails / times out| F[status failed, PR merge check blocks]
```

## Decisions

| Area | Decision | Why |
|---|---|---|
| Workspace | `crates/core` (domain, names, permissions), `db` (pool, migrations, queries), `git` (git2 + git subprocess), `server` (axum, auth, API, git HTTP, SSH, hooks, embedded web), `runner` (CI) | Domain has no IO; IO crates depend on core only; binaries are thin |
| Database | PostgreSQL 18 only. sqlx runtime queries (`query_as` + `FromRow`), migrations via `sqlx::migrate!`, `#[sqlx::test]` for every query module | One engine to support. Runtime queries avoid an offline cache that parallel work keeps breaking; tests catch query errors instead |
| Git reads and merges | `git2` inside `tokio::task::spawn_blocking` | libgit2 is synchronous |
| Clone and push | Spawn `git upload-pack` / `git receive-pack --stateless-rpc` with argument arrays, never a shell | Real git owns the wire protocol |
| SSH | `russh` on port 2222, public-key auth against `ssh_keys`, only `git-upload-pack` / `git-receive-pack '<owner>/<repo>.git'` allowed | Bitbucket users push over SSH |
| Hooks | Each bare repo's `pre-receive` / `post-receive` runs `kibotos hook <name>`, with user and repo identity passed in env | Branch permissions are enforced even for raw git pushes. Post-receive updates PR heads and queues CI |
| Auth | argon2id passwords. Server-side sessions in Postgres, cookie `kibotos_session` (HttpOnly, SameSite=Lax, Secure on HTTPS). API calls other than GET and HEAD need the `X-Kibotos-Csrf` header unless they carry a bearer token | No session secrets in cookies; Lax cookies plus a header no cross-site form can set defeat CSRF |
| Tokens | Personal access tokens `kbt_<32 random bytes, base62>`, stored as SHA-256. Bearer for the API, HTTP Basic password for git | High-entropy tokens don't need a slow hash; only hashes are stored |
| Names | Owner and repo names match `^[a-z0-9][a-z0-9._-]{0,62}$`, no `..`, no trailing `.git`/`.lock`, reserved words rejected | Blocks path traversal and ref confusion at the boundary |
| Numbers | Issues and pull requests share one per-repo counter (`repos.next_number`); cross-repo references are blocked by composite foreign keys on `repo_id` | `#123` names exactly one thing, and no row can point into another repo |
| Bitbucket parity | Branch permissions (block force-push, deletion and direct writes, by pattern), default reviewers, required approvals, merge checks (approvals, green CI, no open tasks), PR tasks, @mentions, Bitbucket DC importer (git mirror plus REST 1.0 for PRs and comments) | What the team would miss on day one |
| PR merges | Merge commit, squash, fast-forward. Done with git2 in the bare repo; PR heads kept at `refs/pull/<n>/head` | No working trees on the server |
| CI | `.kibotos-ci.yml` in the repo: jobs with `image`, `script`, `needs`, `only` (branches/PRs). The runner calls the server's runner API with a runner token; the server claims jobs for it with `SKIP LOCKED`. The runner runs them via bollard on `DOCKER_HOST`, with no privileged mode, no host mounts, CPU/memory limits and a per-job timeout | Postgres is the queue, so there is no broker to run. A host that runs untrusted code holds a revocable runner token, never database credentials |
| Live logs | The runner posts chunks to the runner API; the server appends them to `job_logs`, `NOTIFY`s, and forwards them over SSE via `LISTEN` | Works across server replicas |
| API | REST under `/api/v1`, OpenAPI from `utoipa` at `/api/v1/openapi.json`. `openapi-typescript` generates `web/src/lib/types/api.ts` from the committed `web/openapi.json` | One contract; frontend types can't drift |
| Errors | `thiserror` per library crate, `anyhow` only in `main`. The server's `AppError` maps to a status code plus `{"error":{"code","message"}}` | Typed errors inside, one wire shape outside |
| Markdown and code | `pulldown-cmark` then `ammonia` sanitising; `syntect` highlighting on the server | No untrusted HTML reaches the browser |
| Config | `clap` derive with `KIBOTOS_*` environment variables; `kibotos serve`, `kibotos migrate`, `kibotos hook`, `kibotos admin create-user` | One binary, discoverable flags |
| Frontend | SvelteKit 3, Svelte 5 runes, TypeScript strict, `adapter-static` SPA fallback, Tailwind v4 tokens in `app.css`, `type` aliases in `src/lib/types` | Static output embeds cleanly. Data loads through the API |
| UI | Pagure's structure: masthead, project header (name, description, clone box), tabs with counts, centred content, plain lists. Own palette, type and icons; no Pagure CSS or assets copied | Simple, fast, familiar |
| Tests | `cargo test` (unit + `sqlx::test` + a real `git clone`/`push` against a spawned server), `svelte-check`, `bun test`, Playwright on Firefox for end-to-end flows | Every phase is proven on the running chain |
| Repo CI | GitHub Actions: fmt, clippy `-D warnings`, tests against a Postgres service, web check and build, Playwright Firefox | The same gates as local |
| License | Apache-2.0 | Patent grant, accepted by enterprise legal teams; sole author, so it can still be changed |

## What can go wrong

| Risk | Handling |
|---|---|
| Path traversal or shell injection via names | Allow-list regex at the boundary; git spawned with argument arrays |
| Force-push or delete on a protected branch | `pre-receive` hook rejects it with the rule name |
| Leaked token | Only hashes stored; tokens revocable; scopes `repo:read`, `repo:write`, `admin` |
| CI job escapes or hogs the host | No privileged mode, no mounts, limits, timeout; a runner crash leaves the job `running` past its lease, which then gets re-queued |
| Merge race on the same target | Merge takes a row lock on the PR and checks the target hasn't moved (compare-and-swap on the ref) |
| Database lost | Issues and PRs are lost, code is not. `pg_dump` plus a repo tarball documented under backups |
| Bitbucket importer meets an API shape we didn't capture | Importer is idempotent and resumable per repo; failures are recorded per item, never silently skipped |

## Rollback

Each phase is one commit on `main`. Migrations are additive only; a release rolls back by deploying the previous binary, since new columns are nullable or defaulted.
