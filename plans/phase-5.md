# Phase 5: pull requests

## Summary

A team member opens a pull request from one branch to another in the same repo. Reviewers discuss it in general and inline comments, attach tasks, and approve it or mark it **Needs work**. Someone with `Action::Write` merges it with a merge commit, a squash or a fast-forward once its merge checks pass. Semantics follow Bitbucket Data Center. Pages follow Pagure.

0001 already holds `pull_requests`, `pr_comments` (anchor and parent), `pr_reviews`, `pr_tasks` and the merge-check columns on `repos` (`required_approvals`, `require_resolved_tasks`, `require_passing_ci`). All are merged and unused. Migration `0004_pulls.sql` adds only what is missing: the draft flag, a cached merge snapshot, a needs-work check and `pr_events`.

Two shapes were sketched. Shape A derives everything from git on each read, and the hook does nothing. It can't keep `refs/pull/<n>/head`, record who pushed, or write "updated" events. Shape B, chosen, makes the PR row own a snapshot: `head_sha`, plus `base_sha`, `merge_base_sha` and mergeability keyed by the target tip. One idempotent `pull::refresh` keeps it current. The post-receive hook calls it eagerly for pushed branches, and reads and merges call it to catch up, so a failed hook only delays an update.

```mermaid
flowchart TD
  P[git push moves or deletes branch X] --> H["post-receive: refresh the 20 newest open PRs with source X; decline PRs whose source or target X was deleted"]
  H --> RF
  O[POST /pulls] --> V{"source and target are branches, differ, source ahead > 0, reviewers can read?"}
  V -->|no| I[422 field named]
  V -->|"open PR for the pair"| D[409 pull_exists]
  V -->|yes| N["tx: repos::next_number, insert, reviewers"] --> RF
  G["GET /pulls/n, /diff, /activity"] --> RF
  RF["pull::refresh: lock PR row FOR UPDATE"] --> S{source tip}
  S -->|"branch gone"| DC["state declined, event declined"]
  S -->|"= head_sha"| K
  S -->|moved| U["refs/pull/n/head := tip, head_sha := tip, event updated {from, to, added, forced}"] --> K
  K{"(head_sha, target tip) = (head_sha, base_sha)?"}
  K -->|yes| R[reply]
  K -->|no| M["git2 merge_commits in memory: clean, conflicted paths or unrelated; store with base_sha"] --> R
  MG[POST /pulls/n/merge] --> A{"may(Merge): Write"}
  A -->|no| F[403 forbidden]
  A -->|yes| L[lock row, refresh]
  L -->|"head_sha differs from request.head"| HM[409 head_moved]
  L --> C{"core::pull::checks"}
  C -->|any fails| NM[409 checks_failed]
  C -->|pass| GM{strategy}
  GM -->|"fast_forward, target not an ancestor of head"| NF[409 not_fast_forward]
  GM -->|"merge or squash"| T["write tree and commit objects, no ref yet"]
  GM -->|"fast_forward ok"| CAS
  T --> CAS{"CAS refs/heads/target from base_sha"}
  CAS -->|"moved or locked"| TM[409 target_moved]
  CAS -->|ok| W["row merged: strategy, merge_sha, merged_by, merged_at; event merged; commit"]
  W --> DS{delete_source?}
  DS -->|"branch still at head, not default, no other open PR from it, every PR into it can move to the target"| DEL["retarget PRs into it, delete ref with CAS"]
  DS --> OK[200 Pull]
  DEL --> OK
```

## Data shapes

```sql
-- 0004_pulls.sql, additive only
alter table repos add column require_no_needs_work boolean not null default false;
alter table repos add constraint repos_required_approvals_max check (required_approvals <= 5);

alter table pull_requests
    add column draft boolean not null default false,
    add column base_sha text check (base_sha ~ '^[0-9a-f]{40}([0-9a-f]{24})?$'),        -- target tip the snapshot used
    add column merge_base_sha text check (merge_base_sha ~ '^[0-9a-f]{40}([0-9a-f]{24})?$'),
    add column mergeability text check (mergeability in ('clean', 'conflicted', 'unrelated')),
    add column conflicts text[] not null default '{}',                                  -- at most 50 paths
    add constraint pull_requests_snapshot_check check ((base_sha is null) = (mergeability is null));
create index pull_requests_open_target_idx on pull_requests (repo_id, target_branch) where state = 'open';

create table pr_events (   -- same shape as issue_events
    id bigint generated always as identity primary key,
    repo_id bigint not null,
    pr_id bigint not null,
    actor_id bigint references users (id) on delete set null,
    event jsonb not null,
    kind text not null generated always as (event ->> 'kind') stored
        check (kind in ('updated', 'reviewer_added', 'reviewer_removed', 'approved', 'unapproved', 'needs_work',
                        'merged', 'declined', 'reopened', 'retargeted', 'title_changed', 'referenced')),
    source bigint generated always as ((event ->> 'source')::bigint) stored,
    created_at timestamptz not null default now(),
    check ((kind = 'referenced') = (source is not null)),
    foreign key (repo_id, pr_id) references pull_requests (repo_id, id) on delete cascade
);
create index pr_events_pr_idx on pr_events (repo_id, pr_id, created_at);
create index pr_events_actor_id_idx on pr_events (actor_id) where actor_id is not null;
create unique index pr_events_reference_key on pr_events (pr_id, source) where kind = 'referenced';
```

```rust
// kibotos-core: pull.rs (pure, unit-tested). issue.rs's Act and Event grow; one Event enum serves both timelines.
pub enum PullState { Open, Merged, Declined }                 // wire_enum!
pub enum Strategy { Merge, Squash, FastForward }              // "merge" | "squash" | "fast_forward", as in 0001
pub enum ReviewState { Pending, Approved, NeedsWork }         // 0001 spells Bitbucket's UNAPPROVED as "pending"
pub enum Side { Old, New }
pub enum Mergeability { Clean { fast_forward: bool }, Conflicted { paths: Vec<String> }, Unrelated }
pub struct Rules { pub required_approvals: u8, pub resolved_tasks: bool, pub no_needs_work: bool } // repos columns
pub struct Facts { pub approvals: u32, pub open_tasks: u32, pub needs_work: u32, pub draft: bool,
                   pub mergeability: Mergeability }
pub enum Check { Approvals { have: u32, need: u8 }, Tasks { open: u32 }, NeedsWork { count: u32 }, Conflicts, Draft }
pub struct Outcome { pub check: Check, pub passed: bool }
pub fn checks(rules: &Rules, facts: &Facts) -> Vec<Outcome>;  // enabled rules, plus Conflicts and Draft always
// Act gains Review (Read and not own) and Merge (Write). Event gains Updated { from, to, added: u32, forced: bool },
// ReviewerAdded/ReviewerRemoved { user }, Approved, Unapproved, NeedsWork, Merged { strategy, sha }, Declined,
// Retargeted { from, to }; Reopened, TitleChanged and Referenced are shared with issues.

// kibotos-git: pull.rs, git2 in spawn_blocking, no working tree, every ref write compare-and-swap
pub struct Tips { pub source: Option<Sha>, pub target: Option<Sha> }            // None: branch gone
pub struct Push { pub added: u32, pub forced: bool }
pub struct Snapshot { pub base: Sha, pub merge_base: Option<Sha>, pub ahead: usize, pub mergeability: Mergeability }
pub struct Signer { pub name: String, pub email: String }
pub struct MergeRequest { pub target: String, pub base: Sha, pub head: Sha, pub strategy: Strategy,
                          pub message: String, pub author: Signer, pub committer: Signer }
pub struct Placed { pub line: Option<u32>, pub excerpt: Vec<String> }            // None: outdated
impl Store {
    pub async fn tips(&self, owner: &str, name: &str, source: &str, target: &str) -> Result<Tips, Error>;
    pub async fn track(&self, owner: &str, name: &str, number: i64, old: Option<&Sha>, new: &Sha) -> Result<Push, Error>;
    pub async fn snapshot(&self, owner: &str, name: &str, base: &Sha, head: &Sha) -> Result<Snapshot, Error>;
    pub async fn merge(&self, owner: &str, name: &str, request: MergeRequest) -> Result<Sha, Error>;
    pub async fn delete_branch(&self, owner: &str, name: &str, branch: &str, expected: &Sha) -> Result<bool, Error>;
    pub async fn range(&self, owner: &str, name: &str, from: &Sha, to: &Sha, page: usize) -> Result<Listing<CommitSummary>, Error>;
    pub async fn place(&self, owner: &str, name: &str, path: &str, from: &Sha, to: &Sha, lines: &[u32]) -> Result<Vec<Placed>, Error>;
}
// Error gains Conflicted(Vec<String>), NotFastForward, RefMoved. The PR diff reuses Store::diff(merge_base, head).

// kibotos-db: pulls.rs (rows, list and counts, create, lock, snapshot, state changes, reviewers, events, activity),
// reviews.rs (comments, tasks, review state). repos.rs: RepoAccess gains open_pulls and Rules; RepoPatch gains Rules.
// issues::reference inserts into issue_events and pr_events in one statement, so #N in any body lands on either.
// Error gains PullExists (409 pull_exists).

// kibotos-server: pull.rs owns refresh, merge and on_push, shared by api/pulls.rs and hook.rs.
pub async fn refresh(db: &PgPool, store: &Store, repo: &Repo, number: i64, actor: Option<i64>) -> Result<Pull, AppError>;
pub async fn on_push(db: &PgPool, store: &Store, repo: &Repo, actor: i64, updates: &[RefUpdate]);
```

## HTTP contract

Paths are under `/api/v1/repos/{owner}/{name}`, tag `pulls` in `/api/v1/openapi.json`. **V** = optional viewer, **S** = signed in (session, or token with `repo:write`). Every route answers 404 `not_found` for a missing repo, a missing PR, or a repo the viewer can't read. Writes answer 401 to anonymous and 403 when `may` refuses. Title 1 to 255 chars, bodies and comments 1 to 65,536, tasks 1 to 1,000, NUL refused.

| Method and path | Auth | Request | Success | Errors |
|---|---|---|---|---|
| `GET /compare` | V Read | `?source=&target=` (branch names) | 200 `Compare {source, target, merge_base\|null, ahead, behind, commits: CommitSummary[] (newest 100), diff: Diff, pull: number\|null}` | 404 `unknown_ref`, 422 `source`, `target` |
| `GET /pulls` | V Read | `?state=open\|merged\|declined\|all` (open), `author`, `reviewer`, `page` | 200 `PullPage {pulls, more, open, merged, declined}`, newest first, 50 a page; counts apply every filter but state | 422 `state`, `page` |
| `POST /pulls` | S `Open` | `{title, body?, source, target, reviewers?: username[], draft?}` | 201 `Pull` | 409 `pull_exists`; 422 `source` (missing, no commits ahead), `target`, `reviewers` (author, can't read, over 20), `title` |
| `GET /pulls/{n}` | V Read | | 200 `Pull`, refreshed | |
| `PATCH /pulls/{n}` | S `Edit`, open only | `{title?, body?, target?, reviewers?: username[], draft?}`; sets replace, unchanged fields write no event | 200 `Pull` | 403, 409 `not_open` or `pull_exists`, 422 (`reviewers` also when it drops a reviewer who marked needs work, below Manage) |
| `GET /pulls/{n}/diff` | V Read | | 200 `Diff` (phase 3 type), merge base to head | |
| `GET /pulls/{n}/commits` | V Read | `?page=` | 200 `CommitPage {commits, more}`, merge base to head | 422 `page` |
| `GET /pulls/{n}/activity` | V Read | | 200 `Activity {items: Item[]}`, oldest first, unpaged | |
| `POST /pulls/{n}/comments` | S `Comment` | `{body, parent?: id, anchor?: {path, side, line}}` | 201 `Comment` | 422 `anchor` (line not in the current diff), `parent` (not a top-level comment of this PR), `body`, over 1,000 comments |
| `PATCH`, `DELETE /pulls/{n}/comments/{id}` | S `EditComment`, `DeleteComment` | `{body}` | 200 `Comment`, 204 | 403; 409 `comment_in_use` (delete with replies or tasks) |
| `POST /pulls/{n}/comments/{id}/tasks` | S `Comment` | `{body}` | 201 `Task` | 404, 422 `body` |
| `PATCH /pulls/{n}/tasks/{id}` | S: `state` by the task author, PR author or Write; `body` by the task author | `{body?, state?: open\|resolved}` | 200 `Task` | 403, 422 |
| `DELETE /pulls/{n}/tasks/{id}` | S task author or Manage | | 204 | 403 |
| `PUT /pulls/{n}/review` | S `Review` | `{state: approved\|needs_work\|pending}`; adds the viewer as a reviewer | 200 `Reviewer` | 403 (the author), 409 `not_open` |
| `POST /pulls/{n}/merge` | S `Merge` | `{strategy, head, message?, delete_source?}` | 200 `Pull` | 403; 409 `not_open`, `head_moved`, `checks_failed`, `conflicted`, `not_fast_forward`, `target_moved`; 422 `message` |
| `POST /pulls/{n}/decline`, `POST /pulls/{n}/reopen` | S `SetState` | | 200 `Pull` | 409 `not_open`, `not_declined`, `pull_exists`; 422 `source` (branch gone) |
| `PATCH /repos/{owner}/{name}` | S Manage | gains `merge_checks?: {required_approvals: 0-5, resolved_tasks, no_needs_work}` | `RepoDetail` gains `open_pulls`, `merge_checks` | 422 `merge_checks` |

```text
Reviewer     {username, state: pending|approved|needs_work, commit_sha|null, updated_at}
PullSummary  {number, title, state: open|merged|declined, draft, author|null, source, target, reviewers: Reviewer[],
              tasks: {open, resolved}, comments, created_at, updated_at}
Pull         PullSummary & {body, html, head_sha, merge_base|null, ahead, strategy|null, merge_sha|null,
              merged_by|null, merged_at|null, closed_at|null,
              mergeability: {status: clean|conflicted|unrelated, fast_forward, conflicts: string[]},
              checks: {kind: approvals|tasks|needs_work|conflicts|draft, passed, have|null, need|null}[],
              can: {edit, review, merge, set_state, comment}}
Anchor       {path, side: old|new, line, commit_sha, position: number|null, excerpt: string[]}   position null = outdated
Comment      {id, author|null, body, html, anchor: Anchor|null, created_at, edited_at|null, can_edit, can_delete,
              tasks: Task[], replies: Comment[]}                         replies: one level, no anchor
Task         {id, comment_id, author|null, body, state: open|resolved, resolved_by|null, resolved_at|null,
              can_resolve, can_delete}
Item         {kind: comment} & Comment | {kind: event, id, actor|null, created_at, event: Event}
```

## Decisions

| Area | Decision |
|---|---|
| Numbers and refs | `create` calls `repos::next_number` in its transaction, so `#N` spans issues and PRs. `issues::numbers` already resolves numbers in both tables, and `render` already links `pulls/N`. |
| PR head | `refs/pull/<n>/head` is written only by `refresh`, while it holds the PR row lock. It keeps the head reachable after the branch is deleted. Pre-receive already refuses pushes outside `refs/heads/` and `refs/tags/`, so nobody can forge it. |
| Hook | After `record_push`, `post-receive` calls `pull::on_push` with the pusher as actor. It refreshes at most the 20 newest open PRs from the pushed branches, each in its own short transaction. A deleted source or target branch declines its open PRs. A moved target stores nothing, because mergeability is computed on the next read. The hook gains `KIBOTOS_USER_ID` (already in env) and `KIBOTOS_REPOS`, the store root passed by `git_http.rs` and `ssh.rs`. |
| Mergeability | `merge_commits` in memory, under a `history_slots` permit. Cached on the row by `(head_sha, base_sha)` and recomputed when the target tip differs. No merge base gives `unrelated`, which blocks merging. Merged and declined PRs keep their last snapshot, so their diff stays fixed. |
| Diff | Merge base to head, like Bitbucket's three-dot diff, through `Store::diff` with phase 3 caps. |
| Strategies | Merge: two parents, author and committer the merger, message `Merge pull request #N from <source>` then a blank line and the title. Squash: one parent, author the PR author (the merger if deleted), committer the merger, message `<title> (#N)` then the body. Both accept an edited `message`. Fast-forward moves the target to the head, and answers `not_fast_forward` unless the target is an ancestor of the head. Signatures use each user's display name (username when empty) and email. |
| Merge race | Row lock, then `reference_matching` from `base_sha`. A moved or locked target ref is `target_moved`, and the objects already written are left for gc. `head` in the request must match `head_sha`, so nobody merges commits they didn't see. |
| Checks | `core::pull::checks` is the one evaluator for the merge panel and the merge route. Rules come from the `repos` columns, set in repo settings. `conflicts` and `draft` always apply. Phase 6 adds default-reviewer approvals to `Rules`; phase 7 adds `Check::Ci` from `require_passing_ci`. |
| Reviews | The author can't review or be a reviewer. Reviewing adds the viewer as a reviewer, as in Bitbucket. Reviewers must be able to read the repo. Each review records the head it saw in `commit_sha`. Approvals survive new pushes, which is Bitbucket's default, and the UI marks an approval of an older head. A push resets **Needs work** to pending, as Bitbucket does since 7.0 (BSERV-12109). Removing a reviewer who marked needs work takes Manage, the role that can turn the check off, so an author can't drop an objection to pass `no_needs_work`. |
| Inline comments | `commit_sha` is the commit the line numbers refer to: the head for `new`, the merge base for `old`. The line must be in the current diff when the comment is created. On read, `Store::place` diffs that file's blob from `commit_sha` to the current commit of the same side and shifts the line by the hunks above it. A line inside a changed hunk, or a file that moved, comes back with `position` null and shows as outdated. One `place` call runs per `(path, side, commit_sha)` group. |
| Tasks | A task hangs off a comment and is plain text. Deleting a comment that has replies or tasks is refused, so a task can't vanish through a cascade and slip past the tasks check. |
| Decline and reopen | Author or Write (`SetState`). Reopen needs the source branch, refreshes the head, and is refused while another open PR uses the same pair. |
| Delete source | After the merge commits, only when the branch still points at the head, isn't the default branch, and is no other open PR's source. Open PRs into it are retargeted to the merged PR's target in the same transaction, as Bitbucket does; one that can't move (it comes from that target, or the pair is already open) keeps the branch. A refusal leaves the merge done and adds a note to the reply. |
| UI | Tabs: Overview, Files, Commits, Issues *n*, **Pull requests *n***, Branches *n*, Tags *n*, Settings. |

## Layout (backend and web own disjoint files)

| Owner | Files |
|---|---|
| Backend | `crates/db/migrations/0004_pulls.sql`, `crates/core/src/{lib,issue,pull}.rs`, `crates/db/src/{lib,repos,issues,pulls,reviews}.rs`, `crates/git/src/{lib,pull}.rs`, `crates/server/src/{pull,hook,git_http,ssh,error}.rs`, `crates/server/src/api/{mod,repos,issues,pulls,reviews}.rs`, `Cargo.lock`, `web/openapi.json` |
| Web | `web/src/**` (with `types/api.ts` from `make api`), `web/e2e/**` |

Backend commits the contract first: wire types, stub `#[utoipa::path]` handlers and `web/openapi.json`. Web then builds against the generated types.

Web routes under `[owner]/[repo]/pulls/`: `+page` (list), `new/+page` (compare: `?source=&target=`), and `[number=integer]/` with `+layout` (header and sub-tabs), `+page` (Overview), `diff/+page` and `commits/+page`. New components:

- `PullList`: state icon, title, `#n`, Draft badge, `source → target`, author, relative time, reviewer initials ringed by state, open task count, comment count. `PullFilters` holds the Open *n*, Merged *n*, Declined *n* toggle plus author and reviewer selects.
- `PullHeader`: state badge, title with inline edit when `can.edit`, `#n`, author, `source → target`, and Overview, Diff *files*, Commits *n* sub-tabs.
- `Reviewers`: reviewer list with state, an "approved an older version" mark, edit when `can.edit`, and **Approve** and **Needs work** toggles when `can.review`.
- `MergePanel`: each check with a pass or fail mark, a conflict notice listing paths, a strategy picker, a message editor for merge and squash, **Delete source branch**, and **Merge**, disabled until every check passes. A 409 shows its message and reloads the PR.
- `CommentThread`: anchor header (`path:line`, excerpt, **Outdated** badge), replies, tasks with resolve checkboxes, and reply and task forms. The Overview and Diff tabs both use it.

`Timeline.svelte` renders the new `Event` kinds and takes comment actions as props, so issues and PRs share it. `DiffFile.svelte` gains optional `threads` and an `oncomment(side, line)` prop: clicking a line number opens a composer under that line, and threads render under their `position`. Threads whose line isn't shown render at the end of the file block. The compare page uses `GET /refs` for its two branch selects, shows commits with `CommitList` and the diff with `DiffFile`, then the open form (title prefilled from the single commit's subject, `MarkdownEditor`, reviewer picker from `GET /members`, draft checkbox). If a PR for the pair is open, the page links to it. Settings gains a **Merge checks** section. `types/index.ts` brands `Pull.html`, comment `html` and `excerpt` as `SafeHtml`.

## Tests and e2e journeys

Core: table tests of `may` for `Review` and `Merge`, and of `checks` over every rule. Git (temp repos, clean `HOME`): each strategy's tree, parents, author, committer and message; a conflict lists its paths; unrelated histories; fast-forward refusal; CAS refusal when the target moved; `place` keeps, shifts and outdates lines; `track` counts added commits and spots a force-push. DB (`#[sqlx::test]`): issue and PR creation share one number sequence; the open-pair index gives `PullExists`; references land in both event tables idempotently; cross-repo rows are refused; every new FK has an index. Server: each route's 200, 401, 403, 404 (outsider on private) and 422; a `repo:read` token can't comment; the author gets 403 on review; a stale `head` gets `head_moved`; a real `git push` over HTTP moves `refs/pull/<n>/head` and writes `updated`.

`web/e2e/pulls.spec.ts`, Playwright Firefox, real pushes through `sandbox()`. Users: `alice` owns a private repo, `bob` developer, `dave` outsider. Merge checks set to 1 approval, resolved tasks and no needs work.

| Journey | Proves |
|---|---|
| Alice opens issue #1, pushes `feature`, picks `feature → main` on the compare page, sees its commits and diff, and opens #2 with reviewer bob. The tab reads Pull requests 1. `#2` in an issue comment links to the PR. | compare, create, shared numbers |
| Bob clicks a line number on the Diff tab, comments, adds a task, and marks **Needs work**. Alice's merge panel shows approvals 0 of 1, 1 open task and needs work, with **Merge** disabled. | inline comments, tasks, checks |
| Alice pushes a commit that rewrites that line. The Overview shows "updated" with 1 added commit, the Commits tab lists 2, and bob's thread shows **Outdated**. | hook refresh, head ref, outdated anchors |
| Alice sees no **Approve**, and `PUT /review` is 403 for her. She resolves the task. Bob approves. Every check passes, and alice merges with a merge commit and **Delete source branch**. `main`'s log shows "Merge pull request #2 from feature", and Branches no longer lists `feature`. | self-approval block, merge commit, delete source |
| Bob opens #3 and alice squash-merges it: one commit on `main`, author bob, committer alice. A further PR on a branch based on the new `main` merges with fast-forward, and `main` equals its head. A diverged PR shows `not_fast_forward` for fast-forward. | squash, fast-forward |
| A PR that edits the same line as `main` shows the conflict notice with the path, and **Merge** stays disabled. | conflicts |
| Alice declines a PR, the timeline shows it, and the list moves it under Declined. Reopen restores it. | decline, reopen |
| Dave gets 404 on the list, a PR page and the API. Signed out, the private repo's PR is a 404. | privacy |

## What can go wrong

| Risk | Handling |
|---|---|
| Two merges, or a merge and a push, race on the target | Row lock serialises merges of one PR; CAS on the target ref catches pushes and other PRs; the loser gets `target_moved` and nothing moves. |
| Hook and request refresh one PR at once | Both take the PR row lock before reading tips or writing `refs/pull/<n>/head`. `refresh` is idempotent. |
| Merging code nobody reviewed | The merge request carries `head`; a mismatch is `head_moved`. Reviews record the head they saw. |
| Forged PR refs | Pre-receive refuses `refs/pull/*`; only the server writes it. |
| Self-approval | `may(Review)` refuses the author; the author can't be a reviewer. |
| Task removed to bypass a check | A comment with tasks or replies can't be deleted; only the task author or Manage can delete a task, and the timeline keeps the comment. |
| Private data leaks | Every route goes through `auth::repo(Read)`. Reviewers must be able to read the repo. `#N` resolves within the repo only. |
| XSS | Bodies and comments go through `render::discussion`; excerpts through `render::lines`; titles, paths, branch names and task bodies are Svelte text. |
| Push latency with many PRs | The hook refreshes at most 20 PRs. Target moves store nothing. Reads catch up the rest. |
| CPU on large PRs | Phase 3 diff caps, `history_slots` permits for snapshot, diff and `place`, a cached snapshot, 50 conflict paths, and a 1,000-comment cap per PR, counted under the PR row lock so concurrent comments can't pass it. |
| Accepted: the target ref moved but the row update failed | Logged at `error` with the PR number and merge sha. When the head is already in the target, `merge` records the PR as merged with `merge_sha` = the target tip and writes no commit, so a retry of a merge or fast-forward recovers. A squash retry can't see this and would squash again; it needs a database failure between two statements. |
| Accepted: approvals survive new pushes | Bitbucket's default; a reset-on-push setting can come with phase 6. The UI marks approvals of an older head. |
| Accepted: a PR merged by a plain push stays open | Bitbucket marks it merged on push; that can come later as a check in `refresh`. Until then **Merge** records it without a new commit, by the rule above. |

## Proof and rollback

Proof is the full gate from the kickoff plus `e2e/pulls.spec.ts` against `cargo build --release`, then the lead's Firefox walkthrough. Rollback deploys the phase 4 binary. 0004 adds nullable or defaulted columns, one check that existing rows meet, and a table, all of which the old binary ignores.
