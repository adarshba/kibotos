# Phase 3: history

## Summary

A team member reads a repository's history the way they did in Bitbucket. The **Commits** tab lists commits for any ref or path, newest first, 50 a page. A commit page shows the message, author, committer, parents and a highlighted unified diff against the first parent. **Branches** shows each branch's latest commit and how far it is ahead of and behind the default branch. **Tags** shows each tag's commit and, when annotated, its message and tagger. Everything is a git2 read inside `spawn_blocking`, authorized by the phase 1 `auth::repo(Read)`. No migration: phase 3 stores nothing.

Three forks were settled. The log walks with a git2 revwalk instead of parsing `git log` output, which keeps objects typed and follows the git2-for-reads rule. The cost is that the path filter's semantics are ours, written down below. The commit endpoint returns metadata and diff in one reply, not a separate `/diff`, so the commit page makes one call under one permit. The reusable part is `Store::diff(from, to)` and the `Diff` wire type, which phase 5's compare view returns unchanged. Tab counts ride on `RepoDetail`, which already opens the repo, instead of every repo page also fetching `/refs`.

```mermaid
flowchart TD
  R[GET commits, commits/sha, branches or tags] --> A{"auth::repo(viewer, Read)"}
  A -->|"missing, or private and unreadable"| N[404 not_found]
  A -->|token without repo:read or repo:write| F[403 forbidden]
  A -->|ok| P{"ref, path, sha, page parse?"}
  P -->|no| I[422 invalid, field named]
  P -->|yes| S[git slot, spawn_blocking, open bare repo]
  S -->|directory gone| N
  S -->|"ref unknown, or unborn default branch"| U[404 unknown_ref]
  S -->|"no single commit with that prefix"| N
  S -->|log| L["revwalk topo+time from the ref, path filter, skip (page-1)*50, take 51"]
  L --> LO["200 {commits, more}"]
  S -->|commit| D["diff vs first parent, or the empty tree for a root; renames on"]
  D --> C{caps}
  C -->|"over 300 files"| T[first 300 listed, truncated true, changed = full count]
  C -->|"a side over 1 MiB"| G[patch large, counts 0]
  C -->|binary| B[patch binary, counts 0]
  C -->|"line budget of 10,000 spent"| O[patch omitted, counts kept]
  C -->|fits| H[hunks highlighted per line by syntect]
  T & G & B & O & H --> CO[200 CommitDetail]
  S -->|branches or tags| E["all refs peeled to commits, sorted, page sliced, ahead/behind for the page only"]
  E -->|default branch missing| EN[divergence null]
  E --> EO["200 {branches or tags, more}"]
```

## Data shapes

```rust
// kibotos-git: history.rs and diff.rs, git2 in spawn_blocking; Rev, TreePath and resolve() from browse.rs
pub struct Sha(String);  // parse: 7 to 64 hex chars, lowercased; resolved with find_object_by_prefix, never revparse
pub struct Person { pub name: String, pub email: String, pub time: OffsetDateTime } // rfc3339, signature's own offset
pub struct CommitSummary { pub sha: String, pub short: String, pub subject: String,  // short = first 7, no config
                           pub author: Person, pub committer: Person, pub parents: Vec<String> }
pub struct Commit { pub summary: CommitSummary, pub body: String, pub diff: Diff }
pub struct Listing<T> { pub items: Vec<T>, pub more: bool }
pub struct Branch { pub name: String, pub default: bool, pub commit: CommitSummary, pub divergence: Option<Divergence> }
pub struct Tag { pub name: String, pub commit: CommitSummary, pub annotation: Option<Annotation> }
pub struct Annotation { pub message: String, pub tagger: Option<Person> }
pub struct Divergence { pub ahead: usize, pub behind: usize }
pub struct Comparison { pub base: String, pub head: String, pub merge_base: Option<String>, pub divergence: Divergence }
pub struct Diff { pub files: Vec<FileDiff>, pub changed: usize, pub truncated: bool }
pub struct FileDiff { pub status: Status, pub path: String, pub old_path: Option<String>, // old_path only for renames
                      pub additions: usize, pub deletions: usize, pub patch: Patch }
pub enum Status { Added, Modified, Deleted, Renamed }                // a type change counts as Modified
pub enum Patch { Text(Vec<Hunk>), Binary, Large, Omitted }
pub struct Hunk { pub old_start: u32, pub old_lines: u32, pub new_start: u32, pub new_lines: u32,
                  pub header: String, pub lines: Vec<Line> }
pub struct Line { pub kind: LineKind, pub old: Option<u32>, pub new: Option<u32>, pub text: String }
pub enum LineKind { Context, Added, Removed }
impl Store {
    pub async fn stats(&self, owner: &str, name: &str) -> Result<Stats, Error>; // {empty, branches, tags}; replaces is_empty
    pub async fn log(&self, owner: &str, name: &str, rev: &Rev, path: &TreePath, page: usize) -> Result<Listing<CommitSummary>, Error>;
    pub async fn commit(&self, owner: &str, name: &str, sha: &Sha) -> Result<Commit, Error>;
    pub async fn branches(&self, owner: &str, name: &str, page: usize) -> Result<Listing<Branch>, Error>;
    pub async fn tags(&self, owner: &str, name: &str, page: usize) -> Result<Listing<Tag>, Error>;
    pub async fn compare(&self, owner: &str, name: &str, base: &Rev, head: &Rev) -> Result<Comparison, Error>; // phase 5
    pub async fn diff(&self, owner: &str, name: &str, from: Option<&Rev>, to: &Rev) -> Result<Diff, Error>;   // phase 5
}
```

`Error` gains `UnknownCommit(String)`, mapped to 404 `not_found`. `Person`, `CommitSummary`, `Branch`, `Tag`, `Annotation`, `Divergence`, `Status` and `LineKind` derive `Serialize` and `ToSchema`. `Diff`, `FileDiff`, `Patch`, `Hunk` and `Line` stay internal: the server maps them to wire types whose lines carry `html` instead of `text`, so raw text can't be sent where the UI expects safe HTML. `render::lines(path, &[&str]) -> Vec<String>` highlights one hunk with one syntect parse state, closing open spans at each line end. Names, emails, messages and paths with bad UTF-8 are converted lossily.

## HTTP contract

All routes are `GET` under `/api/v1/repos/{owner}/{name}`, listed in `/api/v1/openapi.json`, tag `history`. Auth is `V + Read` as in phase 2. Every route also answers 403 `forbidden` to a token without `repo:read` or `repo:write`, and 404 `not_found` for a missing repo or one the viewer can't read.

| Path | Request | Success | Errors |
|---|---|---|---|
| `/commits` | `?ref=` (default branch), `&path=` (whole repo), `&page=` (1) | 200 `CommitPage {commits: CommitSummary[], more, exists}` (`exists`: the path is at the ref) | 404 `unknown_ref`, 422 `invalid` (`ref`, `path`, `page`) |
| `/commits/{sha}` | `sha` is 7 to 64 hex | 200 `CommitDetail` | 404 `not_found` (unknown or ambiguous), 422 `invalid` (`sha`) |
| `/branches` | `?page=` | 200 `BranchPage {branches: Branch[], more}`, default first, then newest commit | 422 `invalid` (`page`) |
| `/tags` | `?page=` | 200 `TagPage {tags: Tag[], more}`, newest commit first, then name | 422 `invalid` (`page`) |
| (the repo itself) | | `RepoDetail` gains `branches` and `tags` counts | |

```text
Person        {name, email, time}
CommitSummary {sha, short, subject, author: Person, committer: Person, parents: string[]}
CommitDetail  CommitSummary & {body, diff: Diff}
Diff          {files: FileDiff[], changed, additions, deletions, truncated}   sums over listed files
FileDiff      {status: added|modified|deleted|renamed, path, old_path|null, additions, deletions, patch}
Patch         {kind: text, hunks: Hunk[]} | {kind: binary} | {kind: large} | {kind: omitted}
Hunk          {old_start, old_lines, new_start, new_lines, header, lines: DiffLine[]}
DiffLine      {kind: context|added|removed, old|null, new|null, html}
Branch        {name, default, commit: CommitSummary, divergence: {ahead, behind}|null}
Tag           {name, commit: CommitSummary, annotation: {message, tagger: Person|null}|null}
```

## Decisions

| Area | Decision |
|---|---|
| Log order | Every ancestor, not first-parent only, like `git log` and Bitbucket, so a merged branch's commits show up. Sorted `TOPOLOGICAL \| TIME`, so a parent never precedes its child even with clock skew. |
| Path filter | A commit is listed when the entry at `path` (blob or tree oid, or absent) differs from that entry in every parent. A root commit is listed when the path exists. Merges show only when they changed the path against both parents. Side-branch commits are always walked (no history simplification), and renames are not followed, like `git log -- path`. |
| Paging | `page` with 50 per page, matching phase 1's `Page`. The walk takes 51 to set `more`. A page past the end is 200 with no items. Pages can shift if a push lands between requests. |
| Commit lookup | `{sha}` is a hex prefix of at least 7, resolved inside the repo by `find_object_by_prefix` and peeled to a commit. User text never reaches `revparse`, so `HEAD~1`, `@{-1}` and `:/text` are inert. |
| Diff | Against the first parent; a root against the empty tree; a merge against its first parent, which shows what the merge brought in. 3 context lines, renames on at libgit2's 50% similarity with a limit of 1,000, copies off. The "no newline at end of file" markers are dropped. |
| Diff caps | 300 files listed (`changed` keeps the real count). A side over 1 MiB is `large`. 10,000 lines across all hunks; once spent, the rest are `omitted` with counts. Binary and large files report 0/0. |
| Branches | Ahead/behind come from `graph_ahead_behind` against the default branch, only for the 50 on the page. `divergence` is null for the default branch itself and when it doesn't exist. Unrelated histories count every commit on each side. |
| Tags | Peeled to a commit; tags on trees or blobs are skipped in both the list and the count. `annotation` comes from the outermost tag object. |
| Concurrency | History routes take a permit from `history_slots` (cpus / 4, apart from the `git_slots` that clone and push use) and run their git work in a spawned task that holds it, so a client that hangs up cannot free the permit while `spawn_blocking` still runs. |
| UI | Pagure structure, plain lists. Tabs: Overview, Files, Commits, Branches *n*, Tags *n*, Settings. Commits, Branches and Tags show on empty repos and render an empty state without calling the API. Routes: `commits/[ref]/[...path]`, `commit/[sha]`, `branches`, `tags`, all with `?page=`. |

## Layout (backend and web own disjoint files)

| Owner | Files |
|---|---|
| Backend | `crates/git/Cargo.toml` (+`time`), `crates/git/src/{lib,browse,history,diff}.rs`. `crates/server/src/{render,error}.rs`, `crates/server/src/api/{mod,repos,history}.rs` (tests use `TestApp`, extended to build merges, renames and tags with git2). `Cargo.lock`. `web/openapi.json`. |
| Web | `web/src/**` (with `types/api.ts` from `make api`), `web/e2e/**`. |

Backend commits the contract first: wire types, stub `#[utoipa::path]` handlers and `web/openapi.json`. Web then builds against the generated types.

Web: `api.ts` gains `commits`, `commit`, `branches`, `tags`, `commitsHref` and `commitHref`. `types/index.ts` brands `DiffLine.html` as `SafeHtml`. `format.ts` gains `byDay` (groups by committer date in the viewer's zone). New components: `CommitList.svelte` (day headings; rows with avatar initial, subject linked to the commit, author, relative time, short sha with `CopyButton`, and a **Browse files** link to the tree at that sha), `DiffFile.svelte` (status, `old → new` for renames, +/-, a collapse toggle closed past 400 lines, line-numbered rows, `id="file-<path>"`; binary, large and omitted placeholders), `Divergence.svelte` (behind and ahead bars scaled to the page's largest) and `Pager.svelte` (Newer and Older). `RefPicker` takes an `href(rev)` prop so the log reuses it. The tree route's toolbar gains **History**, linking to `commits/<ref>/<path>` for both files and folders. The commit page shows the subject, the body in `pre`, author and committer, parent links, **Browse files**, a file summary with +/- linking to the anchors, a "Showing 300 of N files" note when truncated, then the diffs.

## Tests and e2e journeys

Unit tests in `history.rs` and `diff.rs` build repos with git2 in a temp dir and a clean `HOME`. They cover order with skewed clocks, the path filter on files and folders, a merge that resolved a conflict, sha prefixes (short, unknown, ambiguous, not a commit), each caps branch, renames, root and merge diffs, `compare` with and without a merge base, and tags on trees. Server tests (`#[sqlx::test]`) cover each route's 200, 404 for an outsider on a private repo, 403 for a scope-less token and each 422.

`web/e2e/history.spec.ts` moves phase 2's `sandbox` helper into `fixtures.ts` and pushes over HTTP with a token. It builds `main` with a README, `src/lib.rs`, a PNG, then a binary change to the PNG, a rename of `src/lib.rs` to `src/core.rs`, a deletion of `docs/old.md`, 55 small commits to `notes.txt`, a `feature` branch merged with `--no-ff`, a `wip` branch two commits ahead, a `stale` branch behind, an annotated `v1.0` and a lightweight `v0.1`.

| Journey | Proves |
|---|---|
| Commits shows 50 rows under day headings. **Older** shows the rest, and **Newer** returns to page 1. The merge row links to a commit with two parent links. | log, paging, merges |
| **History** on `src/core.rs` lists exactly the commits that touched it, starting with the rename. **History** on `docs/` lists the deletion. | path filter, folders |
| The rename commit shows `src/lib.rs → src/core.rs` with its +/-. The deletion shows `deleted` and every line removed. The PNG change says "Binary file". The merge diff holds the feature's files. Each summary link jumps to its file anchor. | diff content, counts, anchors |
| Branches puts `main` first with a Default badge, `wip` 2 ahead, `stale` N behind. | ahead/behind |
| Tags shows `v1.0` with its message and tagger, and `v0.1` without. Tab counts read Branches 4 and Tags 2. | tags, counts |
| A new empty repo shows the empty states on all three tabs. After the repo turns private, a signed-out visit to its commit page is a 404, and so is the API. | empty state, privacy |

## What can go wrong

| Risk | Handling |
|---|---|
| Rev syntax injection | `Rev` and `Sha` allow refs or hex only; nothing reaches `revparse`. |
| XSS through diffs, messages or names | Diff lines go through syntect, which escapes. Messages, names, emails and paths are JSON text rendered as Svelte text, never `{@html}`. Only `Html.svelte` takes the branded `SafeHtml`. |
| Private repo leaks | Every route goes through `auth::repo(Read)`; a sha resolves only inside that repo's object store. |
| CPU and memory exhaustion | History slots, 50 per page, 300 files, 1 MiB per side, 10,000 diff lines, rename limit 1,000, ahead/behind only for one page. |
| Host config leaks | `short` is the first 7 hex chars, not `core.abbrev`; diff options are set explicitly. Tests run with a clean `HOME`. |
| Concurrent pushes | Objects are immutable, so a read sees a consistent commit; only the ref tips it starts from can move between pages. |
| Accepted: a path-filtered page deep in a long history walks it from the top each time | A commit-graph cache can come later if a real repo shows it. |
| Accepted: path history stops at a rename, as plain `git log -- path` does | The rename's diff names the old path. |

## Proof and rollback

Proof is the full gate from the kickoff plus `e2e/history.spec.ts` against `cargo build --release`, then the lead's Firefox walkthrough. Rollback means deploying the phase 2 binary. There is no schema change, so nothing else moves.
