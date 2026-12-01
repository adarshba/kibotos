# Forge Project Spec: Rust + Svelte Git Platform

_Starter spec for an implementation agent. Working name: **TBD** (do not use GitLab, Gitea, Pagure or OneDev names or logos)._

## 1. Goal

Build a self-hosted Git collaboration platform delivered as a real product: repositories, pull requests, issues and built-in CI. The backend is written in **Rust**, the frontend in **SvelteKit** with **Bun** tooling. The UI takes its structure from Pagure's simplicity and GitLab's layout ideas. All code is written from scratch; existing forges are used only as behavioral and visual references.

## 2. Hard rules

1. **Do not copy source code, templates, CSS, icons or logos** from any reference project. Reimplement behavior and layout only.
2. Use original branding (name, logo, palette).
3. Do not reimplement the Git wire protocol. Spawn the real `git` binary for clone/push; use `git2` for reads and merges.
4. Never build shell strings from user input. Validate repo and user names strictly (allow-list regex) to prevent path traversal and injection.
5. `git2` is synchronous: wrap calls in `tokio::task::spawn_blocking`.
6. Check each reference project's license before borrowing anything beyond ideas (see section 3).
7. Links below come from research and memory; **verify each URL resolves before relying on it**.

## 3. Reference projects (blueprints)

| Project             | Use it for                                                                       | Language                | Links                                                                                                                                                          |
| ------------------- | -------------------------------------------------------------------------------- | ----------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Pagure**          | Visual style, simple project page, tickets-in-Git idea                           | Python / Flask / pygit2 | Active repo (moved): https://forge.fedoraproject.org/apps/pagure · Old snapshot (read-only, sunset 2026): https://pagure.io/pagure/                            |
| **Gogs**            | Minimal feature scope and data model                                             | Go                      | Docs: https://gogs.io/getting-started/introduction · Docs index: https://gogs.io/llms.txt · Repo: https://github.com/gogs/gogs                                 |
| **OneDev**          | CI/CD UI: builds, jobs, logs, packages, code search                              | Java                    | Live demo: https://code.onedev.io/demo/ · Docs: https://docs.onedev.io · Repo: https://github.com/theonedev/onedev                                             |
| **Tangled**         | Minimal UI, stacked PRs, spindle (CI) and knot (repo host) architecture          | Go                      | Site: https://tangled.org/ · Core repo: https://tangled.org/core · Intro: https://tangled.org/blog/intro/ · Architecture post: https://tangled.org/blog/forge/ |
| **Forgejo / Gitea** | Mature PR, issue and Actions-style CI behavior                                   | Go                      | Forgejo: https://codeberg.org/forgejo/forgejo · Gitea: https://github.com/go-gitea/gitea                                                                       |
| **GitLab**          | Layout inspiration only (sidebar, tabs, merge request page); pipeline YAML ideas | Ruby / Vue              | Docs: https://docs.gitlab.com · CI YAML reference: https://docs.gitlab.com/ci/yaml/                                                                            |

**License notes (verify in each repo's LICENSE file):** Gogs and Gitea are MIT; Forgejo is copyleft (GPL); Pagure is copyleft (GPL); OneDev has its own license agreement. Copying only ideas, layouts and workflows is safe; copying code is not unless the license permits it.

## 4. Tech stack

| Layer                                | Choice                                                                          | Link                                             |
| ------------------------------------ | ------------------------------------------------------------------------------- | ------------------------------------------------ |
| Web framework                        | `axum` + `tokio`                                                                | https://github.com/tokio-rs/axum                 |
| Database                             | PostgreSQL (SQLite for early dev) with `sqlx` and migrations                    | https://github.com/launchbadge/sqlx              |
| Git reads, diffs, merges             | `git2` (libgit2 bindings)                                                       | https://github.com/rust-lang/git2-rs             |
| Pure-Rust Git alternative (optional) | `gix` (gitoxide)                                                                | https://github.com/GitoxideLabs/gitoxide         |
| Git clone/push                       | `git upload-pack` / `git receive-pack` in stateless-RPC mode behind axum routes | https://git-scm.com/docs/http-protocol           |
| Password hashing                     | `argon2` (RustCrypto)                                                           | https://github.com/RustCrypto/password-hashes    |
| Sessions                             | `tower-sessions`                                                                | https://github.com/maxcountryman/tower-sessions  |
| SSH server                           | `russh`                                                                         | https://github.com/Eugeny/russh                  |
| Docker API (CI runner)               | `bollard`                                                                       | https://github.com/fussybeaver/bollard           |
| Syntax highlighting                  | `syntect`                                                                       | https://github.com/trishume/syntect              |
| Markdown                             | `pulldown-cmark`                                                                | https://github.com/pulldown-cmark/pulldown-cmark |
| OpenAPI docs                         | `utoipa`                                                                        | https://github.com/juhaku/utoipa                 |
| Embed frontend in binary             | `rust-embed`                                                                    | https://github.com/pyrossh/rust-embed            |
| Errors and logs                      | `thiserror`, `anyhow`, `tracing`                                                | https://github.com/tokio-rs/tracing              |
| Frontend                             | SvelteKit + TypeScript                                                          | https://svelte.dev/docs/kit                      |
| JS runtime / package manager         | Bun                                                                             | https://bun.sh/docs                              |
| Styling                              | Tailwind CSS                                                                    | https://tailwindcss.com/docs                     |
| Containers                           | Docker / Compose                                                                | https://docs.docker.com/compose/                 |
| Protocol background (Tangled's base) | AT Protocol                                                                     | https://atproto.com                              |

## 5. Repository layout

```
forge/
├── Cargo.toml              # workspace
├── crates/
│   ├── server/             # axum app: REST API, auth middleware, git smart-HTTP, SSE
│   ├── core/               # domain types, permissions, webhooks
│   ├── git/                # git2 wrappers: tree, blob, log, diff, merge
│   ├── db/                 # sqlx queries and migrations
│   ├── runner/             # separate binary: CI job executor (bollard)
│   └── ssh/                # russh git-over-SSH server (later phase)
├── web/                    # SvelteKit app (Bun)
├── docker-compose.yml
└── README.md
```

Bare repositories live on disk at `data/repos/{owner}/{name}.git`; the database stores metadata only.

## 6. Feature scope

### Core

- Signup, login, logout, argon2 password hashing, session cookies
- Personal access tokens (used for HTTP Basic auth on git push)
- Repository create, list, rename, delete; public/private visibility
- Smart-HTTP clone, fetch and push
- File browser, blob view with syntax highlighting, raw download
- Commit log, commit detail and diff view, branches and tags
- README rendering on the project page

### Issues

- Create, comment, open/close
- Labels, milestones, assignees
- Cross-references with `#123`

### Pull requests

- Compare branches (three-dot diff)
- Inline and general comments, review states
- Merge options: merge commit, squash, rebase / fast-forward
- Status checks from CI shown on the PR
- Stretch: stacked PRs and interdiff review (idea from Tangled)

### CI

- `.ci.yml` in the repo (design own schema; GitLab's YAML reference is a syntax inspiration)
- Post-receive hook enqueues a pipeline; the runner polls the queue
- Steps run in Docker containers via `bollard`
- Live log streaming to the UI over SSE; build status feeds back to commits and PRs
- Pages modeled on OneDev: builds list, build detail, job logs

### Platform

- Organizations and teams; roles: owner, maintainer, developer, reporter
- Webhooks, API tokens, deploy keys, OpenAPI docs
- SSH access (later), repo wiki (later), search
- Packaging: Docker image, backup and restore docs

## 7. Initial database schema

```
users(id, username, email, password_hash, created_at)
orgs(id, name, created_at)
org_members(org_id, user_id, role)
repos(id, owner_kind, owner_id, name, description, visibility, created_at)
collaborators(repo_id, user_id, role)
ssh_keys(id, user_id, public_key, title, created_at)
access_tokens(id, user_id, token_hash, scopes, created_at)
issues(id, repo_id, number, author_id, title, body, state, created_at)
issue_comments(id, issue_id, author_id, body, created_at)
labels(id, repo_id, name, color)
merge_requests(id, repo_id, number, author_id, source_branch, target_branch, state, merged_at)
mr_comments(id, mr_id, author_id, path, line, body, created_at)
pipelines(id, repo_id, commit_sha, ref, status, created_at)
jobs(id, pipeline_id, name, status, log, started_at, finished_at)
webhooks(id, repo_id, url, secret, events)
```

## 8. UI direction

- **Layout:** left sidebar for global/project navigation; project page with tabs: Files, Commits, Branches, Issues, Pull Requests, CI, Settings.
- **Feel:** Pagure-level simplicity. Few colors, generous whitespace, fast server-fed pages, no heavy dashboards.
- **Pages to reference visually:** Pagure project page (https://pagure.io/pagure/), OneDev demo build and PR pages (https://code.onedev.io/demo/), Tangled repo view (https://tangled.org/core), GitLab merge request page.
- Own logo, own palette, own name. Do not reuse any project's assets.

## 9. Phases

1. **Foundation:** workspace, axum skeleton, migrations, auth, repo CRUD, Svelte layout shell
2. **Git hosting:** `git init --bare` on create, smart-HTTP clone/push, file tree and blob view
3. **History:** commit log, diffs, branches, README rendering
4. **Collaboration:** issues, then pull requests with merge
5. **CI:** pipeline queue, runner binary, log streaming, PR status checks
6. **Platform:** webhooks, orgs and teams, tokens, SSH
7. **Delivery:** Docker image, Compose file, backups, tests, docs, demo deploy

## 10. Security checklist

- Allow-list validation for usernames and repo names; reject `..`, slashes and leading dots
- Spawn git with argument arrays, never through a shell
- Per-route authorization checks for every git and API call (visibility and role)
- Rate limiting on login and token endpoints
- CI runner isolation: no privileged containers, resource limits, no host mounts
- Store only hashed tokens; sign webhook payloads

## 11. First tasks for the agent

1. Create the Cargo workspace and `web/` SvelteKit project (Bun).
2. Write the first sqlx migration from section 7 (users, repos, tokens).
3. Implement signup/login and repo create (with `git init --bare`).
4. Implement the smart-HTTP clone handler; verify with a real `git clone`.
5. Build the Svelte layout shell and repo list page.
6. Before each later phase, read the matching reference docs in sections 3 and 4.

## 12. Open decisions

- Product name and logo
- Database: Postgres only, or SQLite option for small installs
- CI config schema (own format vs GitLab-like)
- Target users (companies, communities, personal) and license for the product
