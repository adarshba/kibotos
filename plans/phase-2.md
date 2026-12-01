# Phase 2: git hosting

## Summary

A team member clones, fetches and pushes with real git. Over HTTP the password is a personal access token. Over SSH the client signs in with a registered key. Both transports spawn `git upload-pack` or `git receive-pack` through one `Store::spawn`, and both authorize through the phase 1 `auth::repo`. Every bare repo carries `pre-receive` and `post-receive` hooks that run `kibotos hook <name>`. The UI gains a **Files** tab with a ref picker, a tree listing, a highlighted blob view and raw downloads. The overview renders the README.

Migration `0002_pushed_at.sql` adds one nullable column, `repos.pushed_at`. `0001` is already on `main`, so it stays untouched.

Two shapes were weighed for browsing. Shape A has separate tree and blob endpoints and routes. Shape B has one `GET /contents` that returns a tree or a blob, tagged by `kind`, and one UI route. B wins. A README link resolves without knowing whether its target is a file or a directory, and the UI has one loader instead of two plus a redirect. For hooks, shape A passes `-c core.hooksPath=<shared dir>` on every spawn and shape B writes hook files into each repo. B wins because a push that reaches the directory by another path, such as an admin running `git push /srv/...`, still runs the hook, and the hook fails closed without kibotos's env.

```mermaid
flowchart TD
  C[git client] -->|"HTTP: GET info/refs, POST git-upload-pack or git-receive-pack"| H{"Authorization: Basic user:kbt_ token?"}
  C -->|"SSH as git@, public key"| K{"key fingerprint in ssh_keys?"}
  K -->|no| KX["Permission denied (publickey)"]
  K -->|yes, last_used_at touched| E{"exec is git-upload-pack or git-receive-pack 'owner/repo.git'?"}
  E -->|"no, or shell"| EX[stderr: only git commands are allowed, exit 1]
  H -->|"malformed, unknown, expired, not kbt_, or user mismatch"| U[401 + WWW-Authenticate]
  H -->|none| A["auth::repo(anonymous, Read or Write)"]
  H -->|valid| R["auth::repo(user, Read or Write), token scope checked"]
  E -->|yes| R
  A -->|"missing, private, or push"| U
  R -->|missing or unreadable| N[404, SSH: repository not found]
  R -->|role or scope too low| F[403, SSH: no write access]
  A -->|public read| S
  R -->|allowed| S["git slot acquired, hooks ensured, spawn git with argument array, stream both ways"]
  S -->|fetch| OK[pack streamed to client]
  S -->|push| P["pre-receive: kibotos hook"]
  P -->|"ref outside refs/heads/ or refs/tags/"| PX[push rejected, reason shown as remote: line]
  P -->|"ok (phase 6 branch rules plug in here)"| W[refs updated by git]
  W --> Q["post-receive: adopt HEAD if unborn, record_push sets pushed_at and default_branch (phase 7 queues CI here)"]
  Q -->|database down| QX["refs stay updated, remote: warning, next push converges"]
```

## Data shapes

```rust
// kibotos-git: git2 in spawn_blocking, git subprocesses with argument arrays and env_clear
pub enum Service { UploadPack, ReceivePack }            // as_str "git-upload-pack"; action(): Read, Write
pub enum Mode { Advertise, Stateless, Ssh }             // --stateless-rpc [--advertise-refs], or plain
pub struct Rev(String);    // parse: full hex oid, or a name valid under refs/heads/ (git2 is_valid_name)
pub struct TreePath(String); // parse: "" is the root; no NUL, no empty, "." or ".." segments
pub struct Refs { pub head: Option<String>, pub branches: Vec<Ref>, pub tags: Vec<Ref> } // Serialize, ToSchema
pub struct Ref { pub name: String, pub commit: String }
pub struct Entry { pub name: String, pub path: String, pub kind: EntryKind, pub size: Option<u64> }
pub enum EntryKind { Tree, Blob, Symlink, Submodule }
pub enum Node {
    Tree { commit: String, entries: Vec<Entry>, truncated: bool, readme: Option<(String, String)> },
    Blob { commit: String, size: u64, body: Body },
}
pub enum Body { Text(String), Image, Binary, Large }   // NUL in first 8 KiB or bad UTF-8 is binary
impl Store {
    pub async fn refs(&self, owner: &str, name: &str) -> Result<Refs, Error>;
    pub async fn node(&self, owner: &str, name: &str, rev: &Rev, path: &TreePath) -> Result<Node, Error>;
    pub async fn raw(&self, owner: &str, name: &str, rev: &Rev, path: &TreePath) -> Result<Raw, Error>; // git cat-file blob <oid>
    pub async fn ensure_hooks(&self, owner: &str, name: &str) -> Result<(), Error>;  // write only on difference
    pub fn spawn(&self, owner: &str, name: &str, service: Service, mode: Mode, env: &[(&str, &str)])
        -> Result<tokio::process::Child, Error>;                       // kill_on_drop
}
pub fn adopt_head(git_dir: &Path, pushed: &[&str]) -> Result<String, Error>; // HEAD branch after the push

// kibotos-server
pub enum Via { Session { id: i64 }, Token { scopes: Vec<Scope> }, Key { id: i64 } } // Key acts like Session
pub async fn basic(headers: &HeaderMap, state: &AppState) -> Result<Option<Auth>, AppError>; // auth.rs
pub struct HookEnv { pub bin: PathBuf, pub database_url: String }   // AppState also gets ssh_port, git_slots
pub struct RefUpdate { pub old: Option<String>, pub new: Option<String>, pub name: String } // zero oid is None
fn check(update: &RefUpdate) -> Result<(), String>;    // hook.rs seam: phase 6 adds branch_permissions
```

`db::repos::record_push(pool, id, head)` sets `pushed_at = now()`, `updated_at = now()` and `default_branch = head`. `Repo` gains `pushed_at`. `db::ssh_keys::find(pool, fingerprint)` returns the key id and its `User`, and touches `last_used_at` at most once a minute, like tokens.

## HTTP contract

The API routes live under `/api/v1`, are listed in `/api/v1/openapi.json` and use the phase 1 auth codes. `V` is an optional viewer, so a token needs `repo:read` or `repo:write`. Git routes sit outside `/api/v1` and answer errors as `text/plain`, which git prints as `remote:` lines. They accept `/<owner>/<repo>.git/...` and `/<owner>/<repo>/...`. That is unambiguous because no repo name ends in `.git`.

| Method | Path | Auth | Request | Success | Errors |
|---|---|---|---|---|---|
| GET | `/api/v1/meta` | - | | 200 `{version, signup, ssh_port}` | |
| GET | `/api/v1/repos/{owner}/{name}/refs` | V + Read | | 200 `{default_branch, branches: Ref[], tags: Ref[]}`, default branch first, then by name | 404 |
| GET | `/api/v1/repos/{owner}/{name}/contents` | V + Read | `?ref=` (default branch), `&path=` (root) | 200 `Contents` | 404 `not_found` (repo, ref or path), 422 `invalid` (`ref`, `path`) |
| GET | `/api/v1/repos/{owner}/{name}/raw` | V + Read | `?ref=&path=` | 200 bytes, streamed, see below | 404, 422 |
| GET | `/{owner}/{repo}.git/info/refs?service=git-upload-pack` | anonymous if public, else Basic + `repo:read` | | 200 `application/x-git-upload-pack-advertisement`, `Cache-Control: no-cache` | 400 without `service` (no dumb HTTP), 401, 403, 404 |
| GET | `.../info/refs?service=git-receive-pack` | Basic + `repo:write` + Developer | | 200 `application/x-git-receive-pack-advertisement` | 401, 403, 404 |
| POST | `/{owner}/{repo}.git/git-upload-pack` | as fetch | `Content-Type: application/x-git-upload-pack-request`, gzip allowed | 200 `application/x-git-upload-pack-result`, streamed | 401, 403, 404, 415 |
| POST | `/{owner}/{repo}.git/git-receive-pack` | as push | `application/x-git-receive-pack-request`, gzip allowed | 200 `application/x-git-receive-pack-result`, streamed | 401, 403, 404, 415 |

`Contents` is `{kind: "tree", commit, path, entries: Entry[], truncated, readme: {path, html} | null}` or `{kind: "blob", commit, path, size, body}`. `body` is `{kind: "text", language, lines, html}`, `{kind: "image"}`, `{kind: "binary"}` or `{kind: "large"}`. Trees list folders first, then by name, capped at 2,000 entries. Blobs over 1 MiB are `large`, read from the object header only. Text up to 256 KiB is highlighted. Larger text is escaped without highlighting. `raw` sends text as `text/plain; charset=utf-8`, sends PNG, JPEG, GIF, WebP and AVIF by their type and sends the rest as `application/octet-stream` with `attachment`. Every raw reply carries `X-Content-Type-Options: nosniff`, `Content-Security-Policy: sandbox; default-src 'none'`, `Cache-Control: private, no-cache` and a `Content-Disposition` filename.

## Decisions

| Area | Decision |
|---|---|
| Git HTTP auth | Username plus a `kbt_` token in Basic. The username must match the token's owner. Account passwords are refused, because one clone makes up to three requests and each would cost an argon2 hash. Session cookies are ignored on git routes, and git POSTs need the git `Content-Type`, which a cross-site form cannot send. |
| Anonymous replies | An anonymous client gets 401 for a missing repo, a private repo and any push. A signed-in client gets 404 for a repo it can't read, as in phase 1. Nothing reveals that a private repo exists. |
| Spawning | `Store::spawn` runs `git` from `PATH` with `env_clear()`, `GIT_CONFIG_NOSYSTEM=1` and `GIT_CONFIG_GLOBAL=/dev/null`, so host config never leaks in. `serve` fails at start when `git --version` fails. `GIT_PROTOCOL` passes through only as `version=2`, from the HTTP header or the SSH env request. A semaphore of twice the CPU count caps concurrent git processes for both transports. |
| Streaming | The request body goes to stdin through `async-compression` when `Content-Encoding: gzip`. Stdout becomes the response body through `ReaderStream`. stderr goes to the log. Nothing is buffered whole. |
| Hooks | `pre-receive` and `post-receive` hold `: "${KIBOTOS_BIN:?push through kibotos}"` then `exec "$KIBOTOS_BIN" hook <name>`. `init_bare` writes them before the rename. `ensure_hooks` runs before every `receive-pack`, which converges phase 1 repos on their first push. Receive-pack gets `KIBOTOS_BIN` (`current_exe()`), `KIBOTOS_DATABASE_URL`, `KIBOTOS_REPO_ID` and `KIBOTOS_USER_ID`. |
| Hook rules | `pre-receive` accepts only `refs/heads/*` and `refs/tags/*`, which keeps `refs/pull/` for phase 5. Phase 6 adds rules to `check`. libgit2 can't see quarantined objects, so phase 6 runs `git merge-base --is-ancestor` as a subprocess, which inherits git's quarantine env. |
| First push | When HEAD is unborn, `adopt_head` points it at the pushed `main`, then `master`, then the first pushed branch. `post-receive` writes HEAD's branch to `default_branch`. Both steps converge when they run twice. |
| SSH | `russh` 0.65 on `KIBOTOS_SSH_BIND` (default `127.0.0.1:2222`), user `git` only, public-key auth only, 1 s rejection delay, 10 min inactivity timeout. The ed25519 host key lives at `<data>/ssh/host_ed25519_key` with mode 0600. It is written to a temp file and hard-linked into place, so it is never overwritten, and an unreadable key stops startup. The exec parser accepts `git-upload-pack` or `git-receive-pack` with one path, quoted or bare, with or without a leading `/` or `.git`. A shell request gets "Hi <user>, kibotos has no shell access". `Meta.ssh_port` reports the bound port. |
| Shutdown | One cancellation token stops both listeners. `serve` drains for up to 30 s, then exits. `kill_on_drop` kills the children. An interrupted `receive-pack` updates no refs. |
| Rendering | `server/src/render.rs`. `pulldown-cmark` then `ammonia`, with relative `img src` rewritten to `raw` at the commit and relative `a href` rewritten to the UI tree route. `syntect` (`default-fancy`, no C) emits classed spans prefixed `hl-`, which `app.css` colours from palette tokens in light and dark. |
| Crates | `russh` 0.65.4, `syntect` 5.3.0, `pulldown-cmark` 0.13.6, `ammonia` 4.2.5, `async-compression` 0.4.54 (`tokio`, `gzip`), `tokio-util` 0.7.20 (`io`, `rt`), `mime_guess` 2.0.5, `axum-extra` `typed-header`, tokio `process` and `io-util`. |
| UI | The **Files** tab sits between Overview and Settings and goes to `/[owner]/[repo]/tree/[ref]/[...path]`. That one route renders a tree, with its README below, or a blob. The ref is one `encodeURIComponent` segment, so `feature/x` works. The clone box labels HTTP or HTTPS from `page.url.protocol` and takes the SSH port from `Meta`. `SSH_PORT` is deleted. `SafeHtml` returns as a branded type and only `Html.svelte` passes it to `{@html}`. |

## Layout (backend and web own disjoint files)

| Owner | Files |
|---|---|
| Backend | `Cargo.toml`, `Cargo.lock`. `db/migrations/0002_pushed_at.sql`. `db/src/{repos,ssh_keys}.rs`. `git/Cargo.toml`, `git/src/{lib,browse,service,hooks}.rs`. `server/Cargo.toml`, `server/src/{main,app,auth,error,git_http,ssh,hook,render}.rs`, `server/src/api/{mod,account,repos,files}.rs`, `server/tests/git.rs`. `web/openapi.json`. |
| Web | `web/src/**` (including `types/api.ts` regenerated with `make api`), `web/e2e/**`, `web/playwright.config.ts`, `.github/workflows/ci.yml`. |

Backend commits the contract first: DTOs, stub `#[utoipa::path]` handlers and `web/openapi.json`. Web routes: `[owner]/[repo]/+layout.ts` loads `meta` alongside the repo. The overview shows the clone box and the root README, or the empty-repo panel. **About** gains "Last push". `tree/[ref]/[...path]/+page.{ts,svelte}` loads `refs` and `contents` in parallel. New components: `RefPicker.svelte` (a `<details>` list of branch and tag links to each ref's root), `TreeList.svelte`, `BlobView.svelte` (line-number gutter with `#L<n>` anchors, **Raw** and **Download** links, `<img>` for images) and `Html.svelte`.

## Tests and e2e journeys

`server/tests/git.rs` spawns the `kibotos` binary against a `#[sqlx::test]` database. It covers a real clone and push over HTTP and SSH, every 401, 403 and 404 row above, a `refs/pull/1/head` push refused by the hook, a first push of `trunk` only making `trunk` the default branch, a push to a phase 1 repo without hooks, and a gzip fetch. Unit tests cover the parsers, the SSH command parser, host key reuse, render sanitising and raw headers. Every git run uses a temp `HOME` and `GIT_CONFIG_NOSYSTEM=1`.

Playwright adds `e2e/git.spec.ts`. `server.ts` sets `KIBOTOS_SSH_BIND=127.0.0.1:38122`. System `git` and `ssh` run with a temp `HOME`, `-F /dev/null`, `IdentitiesOnly=yes` and their own `known_hosts`. The phase 1 spec that expects `:2222` changes to `:38122`.

| Journey | Proves |
|---|---|
| Create a private repo and a `repo:write` token in the UI. `git clone` over HTTP, commit `README.md` (heading, relative image, link to `src/`), `src/main.rs` and a PNG, then `git push`. The overview renders the README with a loaded image. **Files** lists `README.md` and `src/`. `main.rs` shows highlighted lines. **Raw** is `text/plain` with `nosniff`. The PNG shows as an image. | HTTP clone and push with a PAT, hooks, tree, blob, raw, README |
| Generate an ed25519 key with `ssh-keygen` and add it in settings. Read the SSH URL from the clone box, then clone and push branch `feature/x` with a new file. The ref picker lists `feature/x` and its tree shows the file. **Last push** updates. | SSH auth, port from `Meta`, refs with slashes, `pushed_at` |
| Anonymous `git clone` of the private repo fails with "Authentication failed". A `repo:read` token clones but its push is refused. An unregistered key gets `Permission denied (publickey)`. After the repo is made public, an anonymous clone works. | 401, scope 403, key rejection, public read |
| The clone box on `http://127.0.0.1:38110` says "HTTP". | deferred nit fixed |

## What can go wrong

| Risk | Handling |
|---|---|
| Shell or option injection | Names pass `Store::path` validation. Git gets an argument array with an absolute path. `cat-file` gets only a hex oid. No shell runs anywhere except the fixed hook script. |
| Token guessing or leaks | Tokens carry 256 bits, so no limiter is needed. The `Authorization` header is never logged. Scopes are checked per request. |
| Writes to reserved refs | `pre-receive` refuses anything outside `refs/heads/` and `refs/tags/`. |
| XSS through a README, blob or raw file | `ammonia` sanitises Markdown. `syntect` escapes code. Raw files never go out as HTML or SVG, and they carry `nosniff` and a sandbox CSP. |
| CPU or memory exhaustion | Git slots, 1 MiB blob view, 256 KiB highlighting, 2,000 tree entries, streamed bodies, the SSH rejection delay and the inactivity timeout. |
| Concurrent pushes | git's ref locks order them. `post-receive` is idempotent and adopts HEAD only while it is unborn. |
| Repo deleted during a push | Delete renames the directory first. If the in-flight push makes `remove` fail, the delete returns 500 and the next DELETE converges, as in phase 1. `record_push` on a deleted row changes nothing. |
| Host key loss or races | Create once, never overwrite, refuse to start on a bad key, so `known_hosts` entries stay valid. |
| Accepted: a README can load external images, which shows the viewer's IP to that host | An image proxy can come later. |
| Accepted: no push size limit, and behind NAT the advertised SSH port is the bound port | Push limits, proxy and port settings move to phase 10. |

## Proof and rollback

Proof is the full gate from the kickoff plus `e2e/git.spec.ts` against `cargo build --release`. Rollback means deploying the phase 1 binary. It ignores `pushed_at` and serves no git, so no push reaches the installed hooks.
