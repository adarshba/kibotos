# Contributing

## Check

You need rustup, Bun 1.4 and a Postgres 18 to test against. `make setup` starts one in Podman on `127.0.0.1:55432`. To use your own, set `DATABASE_URL` and `KIBOTOS_DATABASE_URL` first.

```sh
make setup    # Postgres, web deps, migrations
make check    # fmt, clippy -D warnings, cargo tests, web check, lint and tests
make e2e      # Playwright on Firefox, against a release build
```

Run `make check` before you ask for a merge, and `make e2e` when the change touches a user flow. CI runs the same gates.

## Rules

- **No shell strings built from user input.** Arguments go in arrays. Git is spawned, never shelled out to.
- **Names pass an allow-list.** Owner and repo names are rejected at the boundary, not sanitised.
- **Every git and API route checks permissions.** Not most of them. Every.
- **Tokens are stored hashed, webhooks are signed, Docker-executor CI containers are not privileged and do not mount the host.**
- **No code, templates, CSS or logos copied from other forges.** Ideas are free; their source is not ours.
- **The API contract has one source.** Change the handler, regenerate `web/openapi.json` and `web/src/lib/types/api.ts` (`make api`), and commit both. Never hand-edit generated types.
- **Every query module has `#[sqlx::test]` tests.** Queries are checked at runtime, so tests are what catch a bad one.
- **Don't call git2 `Repository::is_empty()`.** libgit2 compares HEAD with the host's `init.defaultBranch`, so it passes on your machine and fails on CI. Check for references instead. Run git tests with a clean `HOME` to catch host-config leaks.

A patch that breaks one of these does not go in, however nice the feature is.

Read [`plans/architecture.md`](plans/architecture.md) before changing code. If you are not sure something belongs, open an issue first and argue for it.

## Commits and PRs

One change per commit, with a message that says why. PRs are squash-merged, so the PR title becomes the commit, in `type(scope): subject` form, such as `feat(import): map Bitbucket reviewers`.

Describe the PR under Why, What changed, Scope, Tradeoffs, Blast Radius and Verification. Migrations are additive only: new columns are nullable or defaulted, so a release can roll back by deploying the previous binary.

## Security

Don't open a public issue for a vulnerability. [SECURITY.md](SECURITY.md) says how to report one.
