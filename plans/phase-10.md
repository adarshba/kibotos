# Phase 10: Delivery

## Summary

kibotos ships as a container image and a Compose stack, with deploy and backup guides. `serve` refuses a stale schema instead of answering 500s. Request bodies refuse unknown fields with a 422 that names the field. Branches can be deleted from the API and the branches page under the same rules as a push. Merged and declined PRs freeze their tasks and say what was merged. Four lanes built this in parallel on disjoint files and were integrated in order: strict, branch-delete, pr-closed, container.

```mermaid
flowchart TD
  S["container start: kibotos migrate && exec kibotos serve"] --> M{"migrate"}
  M -->|fails| X1["exit 1, container restarts"]
  M --> V{"serve: applied vs known migrations"}
  V -->|behind| X2["exit 1: schema out of date (N pending); run kibotos migrate"]
  V -->|ahead| W["WARN, serve anyway (rollback to the previous binary)"]
  V -->|current| R["serve /healthz, /readyz, HTTP 3000, SSH 2222"]
  W --> R
  R --> B{"JSON request body"}
  B -->|"broken JSON, wrong content type"| E400["400 bad_request"]
  B -->|"unknown field, wrong type, missing field"| E422["422 invalid, field = path such as merge_checks.passing_cl"]
  B --> H["handler"]
  H -->|"task write on a merged or declined PR"| E409["409 not_open"]
  H -->|"DELETE branch: default, permission, moved"| EB["409 default_branch / 403 branch_permission / 409 branch_moved"]
  H --> OK["2xx; a branch delete records the push, declines its PRs, queues the push webhook"]
```

## What shipped

| Lane | Change |
|---|---|
| strict | `serve` checks the schema before binding. `#[serde(deny_unknown_fields)]` on every request body, nested `MergeChecks` and `Matcher`, and the phase 9 `ImportRequest`; one `misspelt_fields_are_refused` test per handler module |
| branch-delete | `DELETE /repos/{owner}/{name}/branches/{branch}` through the hook's own permission check and post-receive tail; `can_delete` on the branch list; Delete with a confirm step on the branches page |
| pr-closed | Task create, edit, resolve and delete return 409 `not_open` on closed PRs, under the PR row lock. Header reads "merged N commits into" or "declined". Masthead "+ New" gets its icon and gap |
| container | Multi-stage `Dockerfile` (`server` and `runner` targets, uid 10001), `compose.yaml` with Postgres 18 and an opt-in runner profile, CI `image` job, `docs/deploy.md`, `docs/backup.md` |

## Decisions

| Decision | Why |
|---|---|
| A schema ahead of the binary warns and serves | Rollback deploys the previous binary on the newer additive schema (`architecture.md`) |
| Every shape error is 422, not only unknown fields | Serde has no structured unknown-field error; singling it out means matching message text |
| Runner protocol bodies stay lenient | One Rust type on both sides; strictness would make an older server reject a newer runner |
| Comments stay open on closed PRs; tasks and reviews freeze | Matches Bitbucket |
| Branch delete reuses `hook::refusal` and `hook::received` | One rule set for push and API, so they cannot drift |
| No ENTRYPOINT; `migrate && exec serve` as CMD | `compose exec kibotos kibotos admin ...` works without overrides |

## Risks

| Risk | Status |
|---|---|
| Images and Compose never ran on this machine (no container engine allowed) | Accepted. The CI `image` job builds both images and runs a push and clone over HTTP; it is the only proof |
| Clients that sent extra fields or wrong shapes now get 422 instead of 200 or 400 | Accepted. The web sends declared fields only; e2e covers it |
| `branch_moved` has no API-level test | Accepted. The git crate's compare-and-swap test covers it; the race cannot be forced on demand |
| No published image in a registry | Accepted. The deploy guide builds from a release or points `image:` at your own registry |

## Rollback

Revert the phase commits. No migration was added, so the previous binary runs on the same database. Compose users redeploy the previous image; the volumes are unchanged.
