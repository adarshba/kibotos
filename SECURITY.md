# Security

## Reporting a vulnerability

Report it privately through a GitHub security advisory:

https://github.com/adarshba/kibotos/security/advisories/new

Please don't open a public issue or pull request for a vulnerability.

Include the version or commit, what you did, what you expected, and what happened. A failing request, a repro repository or a short script is the best proof.

I'm one person, so this is best effort. I aim to acknowledge a report within a week and to tell you when a fix ships. Say if you want credit in the advisory.

## What counts

kibotos takes these seriously, so a break in any of them is a vulnerability:

- A git or API route that skips a permission check.
- Path traversal, or shell or argument injection, through owner, repo, branch or ref names.
- A push that gets past a branch rule, including a raw `git push`.
- Session, CSRF or token handling flaws. Tokens are stored as hashes, so a way to read or reuse one counts.
- A webhook that reaches a private address when it shouldn't, or a missing or wrong signature.
- A CI job that escapes its container or reaches the host.
- Untrusted HTML reaching the browser from Markdown or code rendering.

## Known limits

These are documented, so they are not vulnerabilities:

- The runner starts job containers through the Docker socket, which is root on that host. [`docs/deploy.md`](docs/deploy.md) says to run untrusted jobs on a separate host.
- The HTTP port speaks plain HTTP. Put a TLS proxy in front of it, as `docs/deploy.md` describes.

## Supported versions

The latest release and `main`. Fixes ship in a new release; migrations are additive, so you can roll back to the previous binary.
