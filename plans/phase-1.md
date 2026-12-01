# Phase 1: foundation

## Summary

A team member gets an account through open signup or `kibotos admin create-user`. They sign in with a password and manage personal access tokens and SSH public keys. They create, list, view, edit and delete repositories. Each repository is one `repos` row plus one bare repo at `data/repos/<owner>/<name>.git`, and every disk step runs while the transaction holds that row's lock. The UI calls only `/api/v1`. Its types are generated from the OpenAPI spec that the server emits.

No migration. `0001_initial.sql` already has `owners`, `users`, `sessions`, `access_tokens`, `ssh_keys`, `repos` and `collaborators` with the constraints this phase needs.

Two auth shapes were weighed. Shape A resolves the caller in middleware and leaves it in request extensions for handlers to check. Shape B uses typed extractors (`Auth`, `Option<Auth>`, `Session`) plus one `auth::repo` function that every repo route calls. B wins: each handler's signature states what it needs, so nothing hides in extensions. Only CSRF stays a middleware layer, because it is the same rule for every request.

```mermaid
flowchart TD
  Q[request to /api/v1] --> M{"mutation without Bearer, and no X-Kibotos-Csrf header?"}
  M -->|yes| C[403 csrf_required]
  M -->|no| A{"credential: kibotos_session cookie or Bearer kbt_ token"}
  A -->|unknown, expired or revoked| U[401 unauthenticated, if the route needs a user]
  A -->|none| V[anonymous viewer]
  A -->|valid| S[Auth: user plus Session or Token with scopes]
  V --> R{"repo route: auth::repo(owner, name, action)"}
  S --> R
  R -->|missing, or private with no role| N[404 not_found, same body for both]
  R -->|readable, but role or token scope too low| F[403 forbidden]
  R -->|allowed| H[handler]
  H -->|create| T1["tx: insert row, which holds the name. Init bare repo in .tmp-id.git and rename into place, or reuse an empty one. Commit"]
  T1 -->|name taken| X1[409 repo_exists, disk untouched]
  T1 -->|crash before commit| O1[empty bare dir with no row, reused by the next create of that name]
  H -->|delete| T2["tx: lock row, rename to .trash-id.git, remove it (missing is fine), delete row, commit"]
  T2 -->|crash before commit| O2[row stays and dir is gone. The next DELETE converges]
  T1 --> OK[201 RepoDetail]
  T2 --> OK2[204]
```

## Data shapes

```rust
// kibotos-core::access: pure, with serde and utoipa derives, FromStr and as_str for sqlx rows
pub enum Visibility { Public, Private }
pub enum Role { Reporter, Developer, Maintainer, Owner }        // Ord, Reporter lowest
pub enum Scope { RepoRead, RepoWrite, Admin }                   // wire "repo:read" ...
pub enum Action { Read, Write, Manage, Delete }                 // needs Reporter, Developer, Maintainer, Owner
pub fn permits(visibility: Visibility, role: Option<Role>, action: Action) -> bool; // Public + Read needs no role
impl Scope { pub fn covers(self, action: Action) -> bool }      // RepoWrite covers all four, RepoRead only Read

// kibotos-server::auth
pub struct Auth { pub user: db::users::User, pub via: Via }
pub enum Via { Session { id: i64 }, Token { id: i64, scopes: Vec<Scope> } }
pub struct Session(pub Auth);                                   // extractor: 401 unless Via::Session
pub struct RepoAccess { pub repo: db::repos::Repo, pub role: Option<Role> }
pub async fn repo(state: &AppState, auth: Option<&Auth>, owner: &str, name: &str, action: Action)
    -> Result<RepoAccess, AppError>;

// kibotos-git::Store, each call idempotent
pub async fn init_bare(&self, owner: &str, name: &str, id: i64) -> Result<PathBuf, Error>;
pub async fn remove(&self, owner: &str, name: &str, id: i64) -> Result<(), Error>;
pub async fn is_empty(&self, owner: &str, name: &str) -> Result<bool, Error>;
```

Role resolution, in one query in `db::repos`: the repo's owning user gets `Owner`, a site admin gets `Owner` on every repo, and anyone else gets their `collaborators.role` or no role. Phase 8 adds `org_members` to the same query. Session and token secrets are `kbt_` (tokens only) plus 43 characters drawn from `[A-Za-z0-9]` by the OS RNG (256 bits), stored as SHA-256 in `token_hash`.

## HTTP contract (`/api/v1`, spec at `GET /api/v1/openapi.json`)

The Auth column uses these codes:

- `-`: anyone.
- `V`: optional viewer.
- `S`: session cookie only, so a token cannot mint tokens, add keys or change the password.
- `R`: a session, or a token with `repo:read` or `repo:write`.
- `W`: a session, or a token with `repo:write`.

Every error body is `{"error":{"code","message","field"?}}`. Every route can also return 400 `bad_request` (malformed JSON), 403 `csrf_required`, 422 `invalid` with `field`, and 500 `internal`.

| Method | Path | Auth | Request | Success | Errors |
|---|---|---|---|---|---|
| GET | `/meta` | - | | 200 `{version, signup: "open"\|"closed"}` | |
| POST | `/auth/signup` | - | `{username, email, password, display_name?}` | 201 `User`, sets cookie | 403 `signup_closed`, 409 `username_taken` / `email_taken` |
| POST | `/auth/login` | - | `{login, password}` (username or email) | 200 `User`, new session, old one deleted | 401 `bad_credentials`, 429 `rate_limited` + `Retry-After` |
| POST | `/auth/logout` | S | | 204, cookie cleared | 401 |
| GET | `/user` | S or any token | | 200 `User` | 401 |
| PATCH | `/user` | S | `{display_name?, email?}` | 200 `User` | 409 `email_taken` |
| PUT | `/user/password` | S | `{current_password, new_password}` | 204, other sessions deleted | 403 `bad_credentials`, 429 |
| DELETE | `/user/sessions` | S | | 204, every session deleted, cookie cleared | 401 |
| GET | `/user/tokens` | S | | 200 `Token[]` | 401 |
| POST | `/user/tokens` | S | `{name, scopes, expires_at?}` | 201 `{token: Token, secret}`, shown once | 403 `forbidden` (`admin` scope, non-admin), 409 `token_name_taken` |
| DELETE | `/user/tokens/{id}` | S | | 204 | 404 (also for another user's id) |
| GET | `/user/keys` | S | | 200 `SshKey[]` | 401 |
| POST | `/user/keys` | S | `{key, title?}` (title defaults to the key comment) | 201 `SshKey` | 409 `key_taken`, 422 `invalid_key` / `weak_key` |
| DELETE | `/user/keys/{id}` | S | | 204 | 404 |
| GET | `/user/repos?page=` | R | | 200 `Repo[]` with a role, 50 per page, newest update first | 401 |
| GET | `/repos?page=` | V | | 200 `Repo[]`: public, plus private ones with a role | |
| POST | `/repos` | W | `{name, description?, visibility?}` (default `private`) | 201 `RepoDetail` | 409 `repo_exists` |
| GET | `/repos/{owner}/{name}` | V | | 200 `RepoDetail` | 404 |
| PATCH | `/repos/{owner}/{name}` | W + Maintainer | `{description?, visibility?}` | 200 `RepoDetail` | 403, 404 |
| DELETE | `/repos/{owner}/{name}` | W + Owner | | 204 | 403, 404 |

Shapes: `User {id, username, email, display_name, is_admin, created_at}`. `Token {id, name, scopes, created_at, expires_at, last_used_at}`. `SshKey {id, title, algorithm, fingerprint, created_at, last_used_at}`. `Repo {id, owner, name, description, visibility, default_branch, created_at, updated_at}`. `RepoDetail` is `Repo` plus `{empty, role}`. Limits: password 10 to 1024 characters, display name and token name up to 100, description up to 500. Names go through `kibotos_core::validate_owner` and `validate_repo`.

## Decisions

| Area | Decision |
|---|---|
| Sessions | Cookie `kibotos_session`: HttpOnly, SameSite=Lax, Path=/, Max-Age 30 days, fixed expiry. `Secure` when `KIBOTOS_PUBLIC_URL` is `https://`. Login purges expired rows. |
| CSRF | Every `/api/v1` request other than GET and HEAD needs `X-Kibotos-Csrf: 1` unless it carries `Authorization: Bearer`. This covers login and signup too. One rule replaces "JSON body or header" in `architecture.md`. |
| Passwords | `argon2` 0.6, argon2id with default params, in `spawn_blocking`, with a semaphore sized to the CPU count. Unknown logins verify a dummy hash, so timing reveals nothing. |
| Login limit | In memory, keyed by (peer IP, lowercased login). 10 failures in 15 minutes returns 429. A success clears the key. The same limiter guards `PUT /user/password`. |
| Signup | `KIBOTOS_SIGNUP=open\|closed`, default `closed`. A signup signs the user in. `kibotos admin create-user --username --email [--display-name] [--admin]` reads the password from stdin, or prompts twice with `rpassword` on a TTY. |
| Tokens | `last_used_at` is written at most once a minute. Expired tokens return 401. Only site admins may grant `admin`, which covers no repo action in this phase. |
| SSH keys | `ssh-key` 0.6 (0.7 is still a release candidate). Accept ed25519, ecdsa and both `sk-` types, plus RSA of 2048 bits or more. Reject DSA and short RSA with `weak_key`. Store `algo base64` without the comment. Fingerprints are globally unique, because one key must map to one user for SSH. |
| Crates | Add `serde` 1, `utoipa` 6 (`time` feature), `utoipa-axum` 0.3, `axum-extra` 0.12 (`cookie`), `argon2` 0.6, `sha2` 0.11, `rand` 0.10, `ssh-key` 0.6, `rpassword` 7, and axum `macros` for a `Json` extractor whose rejection is `AppError`. |
| Contract | `kibotos openapi` prints the spec. `make api` writes `web/openapi.json`, then runs `openapi-typescript` into `web/src/lib/types/api.ts`. A Rust test fails when `web/openapi.json` is stale, and a `bun test` fails when `api.ts` is stale. `types/index.ts` re-exports named aliases. |
| UI scope | Tabs show Overview, plus Settings for Maintainer and above. Files, commits and the rest come back with their phases. `placeholder.ts`, the `[section]` route and the unused `Counts`, `Commit` and `SafeHtml` types are deleted. |

## Layout (backend and web own disjoint files)

| Owner | Files |
|---|---|
| Backend | `Cargo.toml`, `Cargo.lock`, `Makefile`. `core/src/access.rs`. `db/src/{lib,users,sessions,tokens,ssh_keys,repos}.rs`. `git/src/lib.rs`. `server/src/{main,app,error,auth}.rs`. `server/src/api/{mod,account,tokens,keys,repos}.rs`. `web/openapi.json`. |
| Web | Everything else under `web/`, and the e2e job in `.github/workflows/ci.yml`. |

Backend commits the contract first: DTOs, `#[utoipa::path]` handlers and `web/openapi.json`. Web builds against the table above until then. Each delegate stages only its own paths.

Web routes: `/` is the dashboard (`/user/repos`) when signed in and public repos when anonymous. `/explore` lists every visible repo. `/login`, `/signup`, `/new`, and `/settings/{profile,tokens,keys}` share one settings layout with a side nav. Profile holds display name, email, password and **Sign out everywhere**. `/[owner]/[repo]` shows the overview. An empty repo shows `git clone` and `git remote add` plus `git push -u origin main` for HTTPS and SSH. `/[owner]/[repo]/settings` edits the description and visibility, and deletes the repo after the user types its name. `lib/api.ts` wraps `fetch`: it sets the CSRF header, parses errors into `ApiError`, and turns 401 into `/login?next=<path>`. `next` is accepted only when it starts with `/` and not `//`. The root `+layout.ts` loads the viewer from `GET /user`. Components: `RepoList.svelte` is new, while `Masthead`, `ProjectHeader` and `Tabs` switch to real data.

## E2E journeys (Playwright, Firefox, release binary)

Global setup creates database `kibotos_e2e_<pid>` with `createdb`, then runs `kibotos migrate`. It seeds the site admin `sysadmin` (`admin` is a reserved owner name) with `kibotos admin create-user --admin` and serves on `127.0.0.1:38110` with `KIBOTOS_SIGNUP=open` and a temp data dir. Teardown drops both.

| Journey | Proves |
|---|---|
| Sign up, see the empty dashboard, sign out, sign back in | signup, sessions, logout, viewer in masthead |
| The seeded admin signs in. A wrong password shows an error. The 11th wrong try shows the rate-limit message. | CLI user, login errors, limiter |
| Create a private repo. The overview shows its clone commands. The dashboard lists it. Make it public and edit the description. A second, anonymous context sees it. | create, view, list, edit, visibility |
| An anonymous context opening another private repo gets the 404 page. | 404 for outsiders |
| Delete the repo by typing its name. It is gone from the dashboard, and creating the same name again works. | delete, dir and row consistent |
| Create a `repo:read` token. The secret shows once. Bearer `GET /user/repos` returns 200. After revoke, it returns 401. | tokens end to end |
| Add an ed25519 key and see its `SHA256:` fingerprint. Adding it again shows "already in use". A DSA key is refused. Delete it. | keys, duplicates, weak types |
| Two contexts are signed in. **Sign out everywhere** in one sends the other to `/login` on reload. | logout everywhere |

Rust tests cover the rest: closed signup, the CSRF header, scope and role 403s, expired sessions and tokens, crash recovery of `init_bare` and `remove`, and a stale `openapi.json`.

## What can go wrong

| Risk | Handling |
|---|---|
| Password guessing | argon2id, the per (IP, login) limit, and the same 401 for an unknown user and a wrong password |
| Stolen session cookie | HttpOnly, Lax, Secure on HTTPS. Only the hash is stored. Fixed 30-day expiry, a new session on login, and sign out everywhere |
| CSRF, including login CSRF | Custom header required on every mutation without a bearer token. A cross-site form cannot set it. |
| Leaked token | Only the hash is stored. Shown once, scoped, expiring and revocable. A token cannot create tokens, add keys or change the password. |
| Private repo existence leak | No read access returns the same 404 body as a missing repo. |
| Path traversal in names | `kibotos-core` validation at the API, the `owners`/`repos` check constraints, and `Store::path` validating again |
| Two creates of one name | The unique `(owner_id, name)` insert blocks the second until the first commits. The loser gets 409 and never touches disk. |
| Create racing delete | Both hold the row lock across their disk steps, so the disk order follows the commit order. |
| Crash mid-create or mid-delete | Temp dir plus rename, reuse of an empty orphan, and a deterministic trash name keyed by repo id. Rerunning converges. A rerun refuses an orphan with refs, logs it, and returns 500. |
| argon2 memory under load | The semaphore caps concurrent hashes. |
| Accepted: the limiter is per process, and behind a reverse proxy every client shares the proxy's IP | N replicas allow N times the failures. Behind a proxy, someone can lock one login for 15 minutes. Trusting `X-Forwarded-For` moves to phase 10, with the proxy config. |
| Accepted: open signup reveals taken usernames | Usernames are public in URLs anyway. |

## Proof and rollback

Proof is the full gate in the kickoff plus the e2e suite against `cargo build --release`. Rollback means deploying the phase 0 binary. No schema changed, so its rows stay valid. Phase 0 ignores the sessions and tokens that phase 1 wrote.
