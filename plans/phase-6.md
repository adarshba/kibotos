# Phase 6: branch permissions and default reviewers

## Summary

A repo admin (Maintainer or Owner) protects branches the way Bitbucket Data Center does. Each repo keeps an ordered list of restrictions. A restriction pairs a matcher with a kind: `read_only`, `no_deletes`, `fast_forward_only` or `pull_request_only`. It also lists exempt users. Every restriction that matches a ref applies. Every server-side write path checks them: HTTP and SSH pushes (pre-receive), PR merges and the merge's source deletion. Default reviewer conditions add reviewers to new and retargeted PRs. They also add a merge check, "N of these reviewers approved".

Owners and admins are not exempt unless they are listed. Bitbucket's docs say: "If no exemptions are added, the restriction will apply to everyone" (Using branch permissions, verified). An admin can't lock themselves out, because the settings API is not a git write.

0001 already holds `branch_permissions`, `branch_permission_exemptions`, `default_reviewers` and `default_reviewer_users`. No code reads or writes them (`rg` finds them only in 0001). Migration `0005_branch_rules.sql` adds matcher columns and a position. It also swaps three constraints on these never-written tables. Old binaries never touch the tables, so rollback stays safe.

Two shapes were weighed for enforcement. In Shape A, the hook mirrors rules into a file in each bare repo and reads that file. That leaves two sources of truth and a sync job. In Shape B, chosen, the pure evaluator in `core::branch` gets its rows from one database query. The hook and `pull::merge` share that query. For default reviewers, Shape A stores each PR's quota when the PR is created. Shape B, chosen, computes quotas at read and merge time from the current conditions, so edited conditions apply at once and nothing goes stale.

```mermaid
flowchart TD
  P["git push (HTTP or SSH)"] --> PR["pre-receive: refs outside refs/heads, refs/tags refused (phase 2)"]
  PR --> Q["one query: repo restrictions + exempt flag for KIBOTOS_USER_ID"]
  Q -->|"db error"| FC["refuse whole push: could not check branch permissions"]
  Q --> E["per ref: core::branch::applicable(rules, ref) minus exempt"]
  E -->|"read_only: create, update or delete"| X["remote: <ref> refused: <why> (rule <matcher>)"]
  E -->|"no_deletes: delete"| X
  E -->|"pull_request_only: any direct push"| X
  E -->|"fast_forward_only update"| A{"git merge-base --is-ancestor old new (quarantine env)"}
  A -->|no| X
  A -->|"error"| FC
  A -->|yes| OK[refs updated, post-receive as phase 5]
  E -->|nothing applies| OK
  M["POST /pulls/n/merge"] --> C["core::pull::checks: Facts gain target_read_only (for merger) and default-reviewer quotas"]
  C -->|"read_only on target, merger not exempt; quota short"| CF[409 checks_failed]
  C -->|"pull_request_only, fast_forward_only: allowed"| MG[merge as phase 5]
  MG --> DS{"delete_source: no_deletes or read_only on source for merger?"}
  DS -->|yes| KEEP["branch kept, note: 'feature was kept: branch permission feature/* prevents deleting it'"]
  DS -->|no| DEL[phase 5 delete with retarget, retargeted PRs get default reviewers]
  N["POST /pulls, PATCH target"] --> DR["matching conditions add reviewers: readers only, never the author; reviewer_added events on retarget"]
```

## Data shapes

```sql
-- 0005_branch_rules.sql; constraint names verified against a database migrated to 0001
alter table branch_permissions
    add column matcher text not null default 'pattern' check (matcher in ('any', 'branch', 'pattern')),
    add column position integer not null default 0,
    drop constraint branch_permissions_kind_check,
    add constraint branch_permissions_kind_check
        check (kind in ('read_only', 'no_deletes', 'fast_forward_only', 'pull_request_only')),
    drop constraint branch_permissions_pattern_check,
    add constraint branch_permissions_pattern_check
        check ((matcher = 'any') = (pattern = '') and length(pattern) <= 255),
    drop constraint branch_permissions_repo_id_pattern_kind_key,
    add constraint branch_permissions_rule_key unique (repo_id, matcher, pattern, kind);
alter table default_reviewers
    add column source_matcher text not null default 'any' check (source_matcher in ('any', 'branch', 'pattern')),
    add column target_matcher text not null default 'any' check (target_matcher in ('any', 'branch', 'pattern')),
    alter column source_pattern set default '', alter column target_pattern set default '',
    drop constraint default_reviewers_source_pattern_check, drop constraint default_reviewers_target_pattern_check,
    add constraint default_reviewers_source_check check ((source_matcher = 'any') = (source_pattern = '')),
    add constraint default_reviewers_target_check check ((target_matcher = 'any') = (target_pattern = '')),
    add constraint default_reviewers_required_approvals_max check (required_approvals <= 20);
```

```rust
// kibotos-core: branch.rs (pure, unit-tested)
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Matcher { Any, Branch(String), Pattern(String) }   // parse(kind, value) -> Result<Self, MatcherError>
impl Matcher { pub fn matches(&self, refname: &str) -> bool; }  // full ref name in, e.g. refs/heads/main
pub enum Restriction { ReadOnly, NoDeletes, FastForwardOnly, PullRequestOnly }   // wire_enum!, DB text = JSON
pub struct Rule { pub matcher: Matcher, pub kind: Restriction, pub exempt: bool }  // exempt: for this actor
pub enum Change { Create, Update { forced: bool }, Delete }
pub fn applicable(rules: &[Rule], refname: &str) -> Vec<Restriction>;  // matching, non-exempt, deduped
pub fn refuse(kinds: &[Restriction], change: Change) -> Option<Restriction>; // first that forbids, in enum order
// kibotos-core: pull.rs grows; Rules (the repo-wide MergeChecks wire type) stays as is
pub struct Condition { pub source: Matcher, pub target: Matcher, pub reviewers: Vec<i64>, pub required: u8 }
pub struct Quota { pub have: u32, pub need: u32, pub reviewers: Vec<i64> }
pub fn quotas(conditions: &[Condition], source: &str, target: &str, author: Option<i64>, approved: &[i64]) -> Vec<Quota>;
// Facts gains default_reviewers: Vec<Quota>, target_read_only: bool.
// Check gains DefaultReviewers { have, need }, one per quota with need > 0, and ReadOnly, only when the target is read-only.

// kibotos-db: branch_permissions.rs
pub async fn rules(conn, repo_id, user: Option<i64>) -> Result<Vec<Rule>, Error>;  // the one query (hook, merge, pull view)
// list, create, update (replaces exempt set), delete, reorder(ids) in one tx with the repo row locked
// default_reviewers.rs: conditions(conn, repo_id) -> Vec<Condition> (reviewers = current readers only); list, create, update, delete
// pulls.rs: add_reviewers(conn, repo_id, pr_id, actor, &[Reader]) inserts on conflict do nothing, records reviewer_added
// Error gains RestrictionExists.
// kibotos-git: pub fn is_ancestor(git_dir: &Path, old: &str, new: &str) -> Result<bool, Error>  // git subprocess, env kept
```

`Matcher::matches` follows Bitbucket's pattern rules (verified, "Branch permission patterns"). `Any` matches every `refs/heads/*`. `Branch(b)` matches only `refs/heads/<b>`. `Pattern(p)` matches when `p` equals a segment-aligned suffix of the full ref name, so it covers tags too. `*` and `?` stay inside one segment, `**` spans zero or more segments, and a trailing `/` appends `**`. Matching is case-sensitive, like git refs. Bitbucket's docs don't say, so that is our decision. The matcher is a dynamic-programming match over segments, O(pattern × ref), and never backtracks.

Quota rules: `need = min(required, eligible)`, where eligible is the condition's readers minus the author. `have` counts eligible users with an approved review. These are our rules, so a condition that lists the author can never deadlock a PR.

## HTTP contract

Paths are under `/api/v1/repos/{owner}/{name}`, with tags `branch-permissions` and `default-reviewers`. **M** means signed in with Manage (Maintainer or Owner). A token needs `repo:write`. Errors: 401 anonymous, 403 below Maintainer or a `repo:read` token, 404 for a missing repo or id or one the viewer can't read. Usernames a request adds must be able to read the repo. Ones already on the restriction, condition or pull request are kept even after they lose access, so a list read back can always be sent back. The 20-reviewer cap on a pull request limits what a request adds; default reviewers and approvals can take a pull request past it.

| Method and path | Auth | Request | Success | Errors |
|---|---|---|---|---|
| `GET /branch-permissions` | M | | 200 `Restriction[]` by position | |
| `POST /branch-permissions` | M | `{matcher, kind, exempt?: username[]}` | 201 `Restriction`, appended last | 409 `restriction_exists`; 422 `matcher` (empty, NUL, whitespace, over 255, `branch` not a valid branch name), `exempt` (unknown or no read, over 50), over 100 per repo |
| `PATCH /branch-permissions/{id}` | M | `{matcher?, kind?, exempt?}` (set replaces) | 200 `Restriction` | 409, 422 as above |
| `DELETE /branch-permissions/{id}` | M | | 204 | |
| `PUT /branch-permissions/order` | M | `{ids: number[]}` | 200 `Restriction[]` | 422 `ids` unless exactly the current ids |
| `GET /branch-permissions/preview` | M | `?kind=any\|branch\|pattern&value=` | 200 `{branches: string[], tags: string[], more}`, first 100 | 422 `matcher` |
| `GET /default-reviewers` | M | | 200 `ReviewerCondition[]` | |
| `POST /default-reviewers` | M | `{source, target, reviewers: username[], required_approvals}` | 201 `ReviewerCondition` | 422 `source`, `target`, `reviewers` (empty, unknown or no read, over 20), `required_approvals` (over the reviewer count); over 50 per repo |
| `PATCH`, `DELETE /default-reviewers/{id}` | M | any field of POST | 200, 204 | 422 as above |
| `GET /branches` | V Read | unchanged | each entry gains `restrictions: Restriction kind[]` | |
| `GET /pulls/{n}`, `POST /merge` | unchanged | | `checks[].kind` gains `default_reviewers` (`have`, `need`, `reviewers: username[]`) and `read_only` | merge 409 `checks_failed` names them |

```text
Matcher            {kind: "any"} | {kind: "branch", value} | {kind: "pattern", value}
Restriction        {id, matcher: Matcher, kind: read_only|no_deletes|fast_forward_only|pull_request_only,
                    exempt: username[], created_at}
ReviewerCondition  {id, source: Matcher, target: Matcher, reviewers: username[], required_approvals, created_at}
```

Push refusal, as git prints it:
`remote: kibotos: refs/heads/main refused: main is read-only (branch permission "main"); ask a repo admin for an exemption`. The other reasons read "can't be deleted", "can't be rewritten; pull, then push without --force" and "takes changes only through pull requests; push another branch and open one".

## Decisions

| Area | Decision |
|---|---|
| Semantics | `read_only` refuses create, update and delete, and blocks merges by a non-exempt merger. `no_deletes` refuses delete. `fast_forward_only` refuses a non-fast-forward update. Merge and squash only add commits on top of the target, so they pass. `pull_request_only` refuses every direct push, including create and delete, and allows PR merges. Source deletion after a merge counts as going through the PR, so only `no_deletes` and `read_only` keep the source. |
| Hook | `pre_receive` becomes async. It refuses non-branch refs first (phase 2), then opens one `PgConnection` with a 5 s timeout and runs `branch_permissions::rules` once. It calls `is_ancestor` only for an update that a non-exempt `fast_forward_only` covers. It fails closed on a database or git error. git's ref locks check `old`, so the ancestry check can't go stale. It prints every refused ref, then exits 1. |
| Identity | Exemption uses `KIBOTOS_USER_ID`. Only the server sets it, through `env_clear()` spawns. With no user id, nobody is exempt. Phase 8 adds team and deploy-key exemptions as one more `exists` inside the same query. |
| Merge | `pull::facts` takes `&[Rule]` (for the merger or viewer) and `&[Condition]`. `present` and `merge` load both. `merge` loads them inside its transaction after the row lock, so `checks` stays the one evaluator for the panel and the route. |
| Default reviewers | Create: request reviewers plus readers from matching conditions, minus the author. Defaults never cause a 422. Retarget (PATCH, or a phase 5 stacked retarget): `add_reviewers` with the new target's defaults, which writes `reviewer_added` events. Existing reviewers are kept. |
| Order | `position` decides the list order and which rule a refusal names first. Every matching rule still applies. |
| Branch delete API | It doesn't exist, and adding it isn't trivial (default-branch guard, PR decline, UI), so it moves to Deferred in `tasks/todo.md`. |

## Layout (disjoint files)

| Owner | Files |
|---|---|
| Backend | `crates/db/migrations/0005_branch_rules.sql`, `crates/core/src/{lib,branch,pull}.rs`, `crates/db/src/{lib,branch_permissions,default_reviewers,pulls}.rs`, `crates/git/src/{lib,hooks}.rs`, `crates/server/src/{hook,pull,error}.rs`, `crates/server/src/api/{mod,branch_permissions,default_reviewers,pulls,history}.rs`, `crates/server/tests/git.rs`, `web/openapi.json` |
| Web | `web/src/**` (`types/api.ts` via `make api`, aliases in `types/index.ts`), `web/e2e/**` |

The backend commits the contract first, as stubs plus `openapi.json`. Web routes: `settings/+layout.svelte` adds a Pagure-style side list (General, Branch permissions, Default reviewers). The current `settings/+page.svelte` stays as General. New pages are `settings/branch-permissions/+page.{ts,svelte}` and `settings/default-reviewers/+page.{ts,svelte}`, each a plain list with add, edit and delete. Restrictions also get up and down buttons that call `PUT order`. New components: `MatcherField.svelte` (kind select, value input, debounced preview of matching branches and tags) and `MemberPicker.svelte` (pulled out of the compare page's reviewer picker, then used three times). The branches page shows a lock icon whose title lists `restrictions`. `MergePanel` renders `default_reviewers` ("1 of 2 default reviewers approved: bob, carol") and `read_only` ("main is read-only for you").

## Tests and e2e journeys

Core: matcher table tests (Bitbucket's documented examples, tags, `**`, trailing `/`, case), `applicable` with exemptions, `refuse` per kind and change, and `quotas` capping. DB (`#[sqlx::test]`): `rules` exempt flag per user, unique key gives `RestrictionExists`, reorder, cascades. Server: route 200/401/403/404/409/422; `tests/git.rs` real HTTP and SSH pushes refused and accepted per kind, and a push failing closed when the database is unreachable.

`web/e2e/permissions.spec.ts`, Playwright Firefox, real pushes through `sandbox()`: `alice` owns a repo, `bob` and `carol` are developers, and `carol` is exempt.

| Journey | Proves |
|---|---|
| Alice adds `read_only` on `main`, exempting carol. The preview lists `main`, and Branches shows the lock. Bob's HTTP push and his SSH push print the refusal. Carol's push lands. | read_only, both transports, exemption, preview, badge |
| `no_deletes` on `release/*`: `git push origin :release/1` is refused, and the branch stays listed. | no_deletes, glob |
| `fast_forward_only` on `main`: bob's `push --force` of a rewritten history is refused, and his fast-forward push lands. | rewrite check |
| `pull_request_only` on `main`: bob's direct push is refused. His PR from `feature` merges, and `main` has the merge commit. | PR-only |
| A condition `any → main` with bob and carol, 2 required. Alice opens a PR, and both are listed as reviewers. The panel shows "0 of 2 default reviewers" and **Merge** is disabled. It turns on after both approve. | defaults, quota check |
| `no_deletes` on `feature`: merging with **Delete source branch** succeeds, the page says `feature was kept…`, and Branches still lists it. | delete_source honours rules |

## What can go wrong

| Risk | Handling |
|---|---|
| Hook fails open | Every error path in `pre_receive` refuses the push with a retry message. Tested with an unreachable database. |
| Forged exemption | `KIBOTOS_USER_ID` comes only from the server's `env_clear()` spawn. Clients pass nothing but `GIT_PROTOCOL=version=2`. |
| A server-side ref write skips the rules | There are three such writes. `refs/pull/<n>/head` is outside branches. Merge checks `read_only`. Source deletion checks `no_deletes` and `read_only`. Grepping the git crate for `reference(`/`delete` shows no fourth. |
| Pattern CPU | The match runs over segments in polynomial time, with 255-char patterns and at most 100 rules per repo. |
| Rules edited during a push or merge | The hook and the merge each read one snapshot. Accepted, since a change of a few milliseconds either way changes nothing. |
| Concurrent push during the ancestry check | git updates the ref only if it still holds `old`, which the check used. |
| Leaking rules | Settings endpoints need Manage. Readers see only the restriction kinds on the branch list, never exempt users. |
| Required approvals can't be met | `need` is capped at the eligible readers, minus the author. |
| A `*` pattern also locks tags | That is Bitbucket's behaviour, kept for the phase 9 importer. The preview lists the tags it catches. |

## Proof and rollback

Proof is the full gate, `e2e/permissions.spec.ts` against `cargo build --release`, and the lead's Firefox walkthrough. Rollback deploys the phase 5 binary. It never reads the four tables, and its pre-receive enforces no rules, so pushes keep working.
