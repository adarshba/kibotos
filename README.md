# kibotos

[![ci](https://github.com/adarshba/kibotos/actions/workflows/ci.yml/badge.svg)](https://github.com/adarshba/kibotos/actions/workflows/ci.yml)

A self-hosted git forge that does not hate you. One Rust binary, one Postgres database, real git on disk.

![kibotos: a pull request with inline review and a CI run streaming its log](docs/demo.gif)

A real run: push a branch, open a pull request, review inline, watch CI stream its log, merge.

The name is Greek: κιβωτός, a chest. You put things in it you don't want to lose. Your code, for instance.

## What you get

- **Hosting.** Create, browse, clone and push over smart HTTP and SSH. File tree, blobs, README on the front page, commits, diffs, branches and tags.
- **Pull requests.** Three-dot compare, inline review, approvals, tasks, default reviewers. Merge, squash or fast-forward.
- **Branch rules.** Block force-push, deletion and direct writes by pattern. They run in the git hooks, so a raw `git push` obeys them too.
- **Merge checks.** Require approvals, green CI and no open tasks.
- **Issues.** Labels, milestones, assignees. `#123` and `@user` in any comment link to what they name. Issues and pull requests share one counter.
- **CI.** A `.kibotos-ci.yml` in the repo. A separate runner runs each job in a container and streams the log live. Postgres is the queue.
- **Orgs and teams.** Collaborators, roles, tokens, SSH keys and deploy keys.
- **Webhooks.** Signed. Push, pull request, issue, comment and pipeline events.
- **Search.** Repositories, issues, pull requests and code.
- **API.** REST under `/api/v1`, with an OpenAPI document generated from the code.
- **Bitbucket Data Center importer.** See [below](#import-from-bitbucket-data-center).

Code lives in bare git repositories on disk. The database holds metadata only: lose it and you lose issues and pull requests, not your history. [`docs/backup.md`](docs/backup.md) covers both.

## Install

### With Docker Compose

You need Docker Engine with Compose v2 and a checkout of this repository. The first run builds the image.

```sh
umask 077
printf 'POSTGRES_PASSWORD=%s\nKIBOTOS_PUBLIC_URL=%s\n' "$(openssl rand -hex 24)" https://git.example.com > .env
docker compose up --detach --wait
docker compose exec kibotos kibotos admin create-user --username ada --email ada@example.com --admin
```

The last command asks for the password twice. Then open `KIBOTOS_PUBLIC_URL`. HTTP listens on `127.0.0.1:3000` and git over SSH on `2222`. Sign-up is closed, so admins create the other accounts.

`compose.yaml` also has an optional CI runner behind the `runner` profile. TLS, proxies, upgrades and every setting are in [`docs/deploy.md`](docs/deploy.md).

### With the binary

You need Postgres 18, `git` on `PATH`, [rustup](https://rustup.rs) (`rust-toolchain.toml` picks the compiler) and Bun 1.4. No prebuilt binary is published yet, so build it:

```sh
make build    # builds the web UI, then target/release/kibotos
export KIBOTOS_DATABASE_URL=postgres://user:password@127.0.0.1:5432/kibotos
./target/release/kibotos migrate
./target/release/kibotos admin create-user --username ada --email ada@example.com --admin
./target/release/kibotos serve --bind 127.0.0.1:3000 --data-dir ./data
```

The UI is embedded in the binary, so production runs no JavaScript runtime. Every flag also reads a `KIBOTOS_*` variable; `kibotos serve --help` lists them.

## Import from Bitbucket Data Center

A site admin points kibotos at a Bitbucket Data Center server (7.0 or newer, over HTTPS) with an HTTP access token and a project key. The project becomes an org. Its repositories come over with every branch and tag, and their pull requests come with comments, replies, inline comments, tasks, reviewers, approvals, merge checks, branch permissions and default reviewers. Matched users keep their authorship, unmatched ones show as "Name on Bitbucket", and original timestamps and PR numbers are kept.

Use Admin, then Imports, or the CLI:

```sh
chmod 600 ./bitbucket.token
./target/release/kibotos import bitbucket \
  --url https://bitbucket.example.com \
  --token-file ./bitbucket.token \
  --project KEY
```

The token file must not be readable by group or others. Merge checks, branch permissions and default reviewers need a token with repo admin; without it they are skipped and reported. Open pull requests from forks come over as declined. Add `--repo <slug>` to import one repository. A re-run skips what is already imported and picks up what is not. Failures are listed per item, never dropped.

Not imported yet: `attachment:` links and `@"user"` mentions stay as plain text, and group grants and reviewer groups are reported instead of mapped to teams.

## Status

Every planned phase is merged, and CI runs on every PR and every push to `main`: `cargo fmt`, `clippy -D warnings`, `cargo test` against Postgres, the web checks, a Compose smoke test, and a Playwright suite on Firefox against a release build.

Known gaps:

- The importer is tested against a mock built from Atlassian's published API specs. It has not been run against a live Bitbucket server.
- No image is published to a registry; Compose builds it from source. No prebuilt binary is published yet.
- The Compose stack is proven by CI's `image` job, on Linux.
- CI jobs share no artifacts or caches, and images pull without registry auth.
- The runner starts job containers through the Docker socket, which is root on that host. Run untrusted jobs on a separate host. Its `process` executor, for development, runs jobs with no isolation at all.

[`tasks/todo.md`](tasks/todo.md) lists what is deferred.

## Stack

Rust, axum, tokio, sqlx and git2 on the server. PostgreSQL 18. SvelteKit with Svelte 5, TypeScript and Tailwind, built with Bun and embedded in the binary. Clone and push run the real `git`; libgit2 does reads and merges. [`plans/architecture.md`](plans/architecture.md) has the decisions.

## Contributing

Small patches, one change per commit, a message that says why. [CONTRIBUTING.md](CONTRIBUTING.md) has the rules. Report security issues privately, as [SECURITY.md](SECURITY.md) says.

## License

Apache-2.0. See [LICENSE](LICENSE).
