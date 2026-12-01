kibotos - a git forge that does not hate you

kibotos is a self-hosted place to keep git repositories, review code,
track bugs and run CI. One Rust binary, one database, real git on disk.
That's it. If you wanted a platform with a marketplace, a chatbot and
seventeen dashboards, you know where to find one.

The name is Greek: κιβωτός, a chest. You put things in it you don't
want to lose. Your code, for instance.

It is early. The server runs, serves the UI shell and answers health
checks; repositories, issues and pull requests come next, in the order
listed in tasks/todo.md. plans/architecture.md holds the decisions.
Don't clone this expecting a product; clone it if you want to help
write one.


BUILDING

You need rustup (rust-toolchain.toml picks the compiler), Bun 1.4 and
Podman. Then, from the repo root:

    make setup    # starts Postgres (podman container kibotos-pg on
                  # 127.0.0.1:55432), installs web deps, runs migrations
    make dev      # server on 127.0.0.1:3100, Vite on its own port with
                  # /api, /healthz and /readyz proxied to the server
    make check    # fmt, clippy, cargo tests, web check, lint and tests
    make build    # builds the web UI, then target/release/kibotos

The release binary carries the UI inside it. To run it:

    export KIBOTOS_DATABASE_URL=postgres://kibotos:kibotos@127.0.0.1:55432/kibotos
    ./target/release/kibotos migrate
    ./target/release/kibotos serve --bind 127.0.0.1:3000 --data-dir ./data

Every flag also reads a KIBOTOS_* variable; `kibotos serve --help`
lists them.


WHY

Because every forge out there either does too little, or does far too
much and needs four gigabytes of RAM to show you a diff. Showing a diff
is not hard. Git already did the hard part. A forge's job is to stay out
of its way and put a reasonable UI on top.


WHAT IT WILL DO

 - repositories: create, browse, clone and push over smart HTTP
   (and SSH, later)
 - history: log, commits, diffs, branches, tags, README on the front page
 - issues: open, comment, close, labels, milestones, #123 references
 - pull requests: three-dot compare, inline review, merge, squash or
   fast-forward, CI status on the page
 - CI: a .kibotos-ci.yml in the repo, jobs in containers, logs streamed live
 - orgs, teams, tokens, webhooks, deploy keys, an OpenAPI that matches
   the code

What it will NOT do: reimplement the git wire protocol. We spawn the real
git binary for clone and push, and use libgit2 for reads and merges.
Anyone who thinks they can write a better pack negotiator over a weekend
is welcome to try, somewhere else.


STACK

 - backend: Rust, axum, tokio, sqlx, git2
 - database: PostgreSQL 18
 - frontend: SvelteKit, TypeScript, Tailwind, built with Bun, embedded
   in the binary
 - CI runner: separate binary, runs jobs on Podman or Docker

Repositories live on disk as bare repos under `data/repos/<owner>/<name>.git`.
The database stores metadata. It never stores your code. If you lose
the database you lose your issues; you do not lose your history.


RULES

 - No shell strings built from user input. Ever. Arguments go in arrays.
 - Repo and user names pass an allow-list. "..", slashes and leading
   dots get rejected, not "sanitised".
 - Every git and API route checks permissions. Not most of them. Every.
 - Tokens are stored hashed. Webhooks are signed. CI containers are not
   privileged and do not mount the host.
 - No code, templates, CSS or logos copied from other forges. Ideas are
   free; their source is not ours.

If a patch breaks one of these, it does not go in, however nice the
feature is.


CONTRIBUTING

Send small patches. One change per commit, a commit message that says
why, and tests that prove it. "Fixed stuff" is not a commit message.
"Refactored everything while I was there" is not a patch, it's a threat.

If you are not sure whether something belongs, it probably doesn't.
Open an issue first and argue for it.
