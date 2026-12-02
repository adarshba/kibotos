# Phase 4: issues

## Summary

A team member tracks work in a repository's issue tracker the way Pagure does it. Anyone who can read a repo sees its **Issues** tab, with the open count on the tab. Signed-in readers open issues and comment in markdown. Authors edit their own title and body and close or reopen their own issue. Developers and above (`Action::Write`) label, assign, set milestones, close any issue and manage labels and milestones. `#N` links to issue N of the same repo when it exists, and the target's timeline records "referenced from #M". `@name` links to that user's profile when the user exists.

0001 already holds `labels`, `milestones`, `issues`, `issue_labels`, `issue_assignees`, `issue_comments` and `repos.next_number`, and is merged. Migration `0003_issues.sql` only adds `issues.closed_by` and the `issue_events` table. Phase 4 also adds the two things the feature can't work without: collaborator management (otherwise nobody but the owner can be assigned on a private repo) and a minimal user profile page (the target of `@name`).

```mermaid
flowchart TD
  R[issue request] --> A{"auth::repo(viewer, Read)"}
  A -->|"missing, or private and unreadable"| N[404 not_found]
  A -->|readable| W{write?}
  W -->|"GET"| G[list, issue, timeline, labels, milestones]
  W -->|"POST, PATCH, DELETE"| S{signed in?}
  S -->|no| U[401 unauthenticated]
  S -->|"token without repo:write"| F[403 forbidden]
  S -->|yes| P{"core::issue::may(role, own, act)"}
  P -->|no| F
  P -->|yes| V{"title, body, ids, usernames valid?"}
  V -->|no| I[422 invalid, field named]
  V -->|"label or milestone name taken"| C[409 label_taken or milestone_taken]
  V -->|yes| T["one transaction: lock issue row FOR UPDATE, diff, write, events"]
  T -->|create| X["UPDATE repos SET next_number = next_number + 1 RETURNING, insert issue"]
  T --> RF["scan body for #N, insert referenced events ON CONFLICT DO NOTHING"]
  RF --> O[200 or 201 with rendered html]
  G --> M["render on read: scan all bodies, 1 query for numbers, 1 for usernames, pulldown-cmark then ammonia"]
  M --> O
```

## Data shapes

```sql
-- 0003_issues.sql, additive only
alter table issues add column closed_by bigint references users (id) on delete set null;
alter table issues add constraint issues_closed_by_check check (state = 'closed' or closed_by is null);
create index issues_closed_by_idx on issues (closed_by) where closed_by is not null;

create table issue_events (
    id bigint generated always as identity primary key,
    repo_id bigint not null,
    issue_id bigint not null,
    actor_id bigint references users (id) on delete set null,
    event jsonb not null,  -- serde of core::issue::Event, tagged by "kind"
    kind text generated always as (event ->> 'kind') stored
        check (kind in ('closed', 'reopened', 'labelled', 'unlabelled', 'assigned', 'unassigned',
                        'milestoned', 'title_changed', 'referenced')),
    source bigint generated always as ((event ->> 'source')::bigint) stored,
    created_at timestamptz not null default now(),
    check ((kind = 'referenced') = (source is not null)),
    foreign key (repo_id, issue_id) references issues (repo_id, id) on delete cascade
);
create index issue_events_issue_idx on issue_events (repo_id, issue_id, created_at);
create index issue_events_actor_id_idx on issue_events (actor_id) where actor_id is not null;
create unique index issue_events_reference_key on issue_events (issue_id, source) where kind = 'referenced';
```

```rust
// kibotos-core: issue.rs (pure, unit-tested)
pub enum IssueState { Open, Closed }                  // wire_enum!, like Visibility
pub enum MilestoneState { Open, Closed }
pub enum Act { Open, Comment, Edit, SetState, Triage, EditComment, DeleteComment }
pub fn may(visibility: Visibility, role: Option<Role>, own: bool, act: Act) -> bool;
//   Open, Comment: Read.  Edit, SetState: own or Write.  Triage: Write.
//   EditComment: own.     DeleteComment: own or Manage.
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    Closed, Reopened,
    Labelled { name: String, color: String }, Unlabelled { name: String, color: String },
    Assigned { user: String }, Unassigned { user: String },
    Milestoned { from: Option<String>, to: Option<String> },   // set, change and clear
    TitleChanged { from: String, to: String },
    Referenced { source: i64 },                                // issue (or, in phase 5, PR) number
}

// kibotos-db: repos.rs gains next_number(conn, repo_id), members, set_collaborator, remove_collaborator,
// open_issues on find, an owner filter on list_visible. users.rs gains existing(pool, &[String]).
// issues.rs: Issue, IssueSummary, Filter, Comment, TimelineItem, create, list, find, update, comments, timeline,
// numbers(pool, repo_id, &[i64]) -> Vec<(i64, String)>. labels.rs: Label, Milestone and their CRUD.
pub async fn next_number(conn: &mut PgConnection, repo_id: i64) -> Result<i64, Error>;
// "update repos set next_number = next_number + 1 where id = $1 returning next_number - 1"
```

`Error` gains `LabelTaken` and `MilestoneTaken` (409). The server's `render.rs` gains `Refs { numbers: Vec<i64>, users: Vec<String> }`, `scan(text) -> Refs` and `discussion(text, links, resolved) -> String`; `markdown()` for READMEs keeps its output and shares the internal pipeline.

## HTTP contract

Paths are under `/api/v1/repos/{owner}/{name}` unless they start with `/api/v1/` themselves; all are in `/api/v1/openapi.json`, tag `issues`. **V** = optional viewer, **S** = signed in (session or token with `repo:write`). Every route answers 404 `not_found` for a missing repo or one the viewer can't read. Writes answer 401 to anonymous and 403 when `may` refuses. Bodies and comments are 1 to 65,536 chars, titles 1 to 255, NUL refused.

| Method and path | Auth | Request | Success | Errors |
|---|---|---|---|---|
| `GET /issues` | V Read | `?state=open\|closed\|all` (open), `label`, `assignee`, `author`, `milestone` (names, case-insensitive), `q` (≤ 200), `page` | 200 `IssuePage {issues, more, open, closed}`, newest first, 50 a page; counts apply every filter but state | 422 `state`, `page`, `q` |
| `POST /issues` | S `Open` | `{title, body?, labels?: id[], assignees?: username[], milestone?: id}`; the last three need `Triage` | 201 `Issue` | 403, 422 `title`, `body`, `labels`, `assignees`, `milestone` |
| `GET /issues/{number}` | V Read | | 200 `Issue` | 404 |
| `PATCH /issues/{number}` | S: `Edit` for title/body, `SetState` for state, `Triage` for the rest | `{title?, body?, state?, milestone?: id\|null, labels?: id[], assignees?: username[]}`; sets replace, unchanged fields write no event | 200 `Issue` | 403, 404, 422 (unknown id, assignee who can't read the repo, over 20 labels or 10 assignees) |
| `GET /issues/{number}/timeline` | V Read | `?page=` | 200 `Timeline {items, more}`, oldest first, 100 a page | 404 |
| `POST /issues/{number}/comments` | S `Comment` | `{body}` | 201 `TimelineItem` (comment) | 404, 422 `body` |
| `PATCH /issues/{number}/comments/{id}` | S `EditComment` | `{body}` | 200 `TimelineItem` | 403, 404 (comment of another issue too) |
| `DELETE /issues/{number}/comments/{id}` | S `DeleteComment` | | 204 | 403, 404 |
| `GET /labels` | V Read | | 200 `Label[]` by name | |
| `POST /labels`, `PATCH /labels/{id}`, `DELETE /labels/{id}` | S Write | `{name, color: "#rrggbb", description?}` (PATCH partial) | 201 / 200 `Label`, 204 | 404, 409 `label_taken`, 422 |
| `GET /milestones` | V Read | `?state=open\|closed\|all` (open) | 200 `Milestone[]`, due date then title | 422 |
| `POST /milestones`, `PATCH /milestones/{id}`, `DELETE /milestones/{id}` | S Write | `{title, description?, due_on?: date\|null, state?}` | 201 / 200 `Milestone`, 204 | 404, 409 `milestone_taken`, 422 |
| `POST /markdown` | S Read | `{text}` | 200 `{html}`, rendered exactly as a saved comment | 422 `text` |
| `GET /members` | V Read | | 200 `Member[]`, owner first then name | |
| `PUT /collaborators/{username}`, `DELETE ...` | S Manage | `{role: reporter\|developer\|maintainer}` | 200 `Member`, 204 | 404 unknown user, 422 the owner or `role` |
| `GET /repos/{owner}/{name}` | | `RepoDetail` gains `open_issues` | | |
| `GET /api/v1/users/{username}`, `GET /api/v1/repos?owner=` | V | | 200 `Profile {username, display_name, created_at}`; repos the viewer can see | 404 |

```text
LabelChip     {id, name, color}
IssueSummary  {number, title, state, author|null, labels: LabelChip[], assignees: string[],
               milestone: {id, title}|null, comments, created_at, updated_at, closed_at|null}
Issue         IssueSummary & {body, html, closed_by|null, can: {edit, set_state, triage, comment}}
TimelineItem  {kind: comment, id, author|null, body, html, created_at, edited_at|null, can_edit, can_delete}
            | {kind: event, id, actor|null, created_at, event: Event}
Label         {id, name, color, description, open_issues}
Milestone     {id, title, description, state, due_on|null, open_issues, closed_issues}
Member        {username, display_name, role}
```

## Decisions

| Area | Decision |
|---|---|
| Number space | Shape A was one `numbered` table (repo, number, kind) that issues and PRs reference. Shape B, chosen, keeps 0001's separate `issues` and `pull_requests` tables and makes `repos::next_number` the only allocator, called inside the creating transaction. The `UPDATE ... RETURNING` row lock serialises creators per repo and a rollback returns the number, so there are no gaps and no duplicates. Phase 5 calls the same function. `#N` resolves by `(repo_id, number)` across both tables. |
| Events | One `Event` enum in core, stored as tagged `jsonb`, with `kind` and `source` generated from it so the check and the reference index stay in SQL. Payloads snapshot names (label name and colour, milestone title, username), so a deleted label or milestone still reads right. Adds the `json` feature to workspace `sqlx`. |
| Opened | Not an event: the issue row (author, `created_at`, body) is the timeline's head, so the fact has one owner. Labels and assignees set at creation write no events. |
| Rendering | On read, never stored. A page scans every body first, resolves numbers and usernames in two queries, then renders, so a link appears once its target exists. `#N` and `@name` become pulldown-cmark link events (so text stays escaped), only in text, never in code, links, autolinks or bare URLs. `#N` needs a non-word char or start before it in the rendered text, so `**x**#1` stays text. `@name` uses the owner-name grammar, drops trailing dots, and skips `a@b`. Relative links resolve against the default branch, as in READMEs. Nesting past 32 levels is flattened before ammonia, whose cost grows with depth, and rendering runs on blocking threads. |
| References | Creating or editing an issue body or comment inserts `Referenced { source }` on each other existing issue it names, `ON CONFLICT DO NOTHING`, so retries and edits never duplicate. Removing a reference keeps the event. |
| Edited marker | `edited_at` = `updated_at` when it differs from `created_at`. Both default to the inserting transaction's `now()`, so only a later edit sets it. No new column. |
| Search and filters | `q` matches title or body with `ILIKE`, `%`, `_` and `\` escaped, scoped to one repo. Filters take names; an unknown name gives an empty page, not 422. One label filter per query. Writes take label and milestone ids. |
| Assignees | Must be able to read the repo (`permits(Read)`): any user on a public repo, owner and collaborators on a private one. The picker offers `GET /members`. |
| Concurrency | PATCH locks the issue row `FOR UPDATE`, diffs against what it reads, writes rows and events, and bumps `updated_at` in one transaction. Two triagers serialise; the last label set wins and both diffs are in the timeline. |
| UI | Tabs: Overview, Files, Commits, **Issues *n***, Branches, Tags, Settings. Issues has a sub-nav: Issues, Labels, Milestones. |

## Layout (backend and web own disjoint files)

| Owner | Files |
|---|---|
| Backend | `Cargo.toml` (sqlx `json`), `Cargo.lock`, `crates/db/migrations/0003_issues.sql`, `crates/core/src/{lib,issue}.rs`, `crates/db/src/{lib,repos,users,issues,labels}.rs`, `crates/server/src/{render,error}.rs`, `crates/server/src/api/{mod,repos,account,issues,labels}.rs`, `web/openapi.json` |
| Web | `web/src/**` (with `types/api.ts` from `make api`), `web/e2e/**` |

Backend commits the contract first: wire types, stub handlers and `web/openapi.json`. Web then builds against the generated types.

Web routes under `[owner]/[repo]/issues/`: `+page` (list), `new/+page`, `[number=integer]/+page`, `labels/+page`, `milestones/+page`; plus `[owner]/+page` (profile) and a Collaborators section on the existing settings page. `src/params/integer.ts` is SvelteKit's matcher home. Components: `IssueList` (state icon, title, `#n`, label chips, milestone, author, relative time, comment count, assignee initials), `IssueFilters` (Open *n* / Closed *n* toggle, label, assignee, author and milestone selects, search box; every change is a `goto` of the query string), `LabelChip` (text colour picked for contrast), `MarkdownEditor` (Write and Preview tabs, preview via `POST /markdown`), `Timeline` (comments with edit and delete per `can_*`, one-line events), `IssueSidebar` (labels, assignees, milestone pickers shown when `can.triage`). The issue page shows the title with inline edit when `can.edit`, an Open or Closed badge, `#n`, the body, the timeline, the comment box (sign-in link when anonymous) and Close or Reopen when `can.set_state`. `types/index.ts` brands `Issue.html` and comment `html` as `SafeHtml`. Empty states: no issues, no matches for the filters, no labels, no milestones.

## Tests and e2e journeys

Core: a table test of `may` over every role, visibility, own flag and act. DB (`#[sqlx::test]`): concurrent `create` on one repo yields distinct consecutive numbers; cross-repo label, milestone and event rows are refused; reference events are idempotent; filters and counts; every new FK has an index. Server: each route's 200, 401, 403, 404 (outsider on private) and 422; a `repo:read` token can't comment; `#N` renders only for existing issues of the same repo; `@name` only for existing users; XSS payloads in title, body and label names come back inert.

`web/e2e/issues.spec.ts`, Playwright Firefox, users: `alice` owns a private repo, `bob` developer, `carol` reporter, `dave` outsider.

| Journey | Proves |
|---|---|
| The Issues tab shows the empty state. Alice adds collaborators, then labels `bug` and `feature` and milestone `v1` on the Labels and Milestones pages. | collaborators, label and milestone CRUD |
| Carol opens #1 "Crash on push"; Preview renders her markdown before submit. The tab reads Issues 1. | create, preview, open count |
| Bob opens #2 with "dup of #1, cc @carol, see #99". `#1` and `@carol` are links, `#99` is text. #1's timeline shows "referenced from #2". `@carol` opens her profile. | autolinks, referenced event, profile |
| Bob labels #1 `bug`, assigns carol, sets `v1`; each shows in the timeline and the list shows the chip, carol's initial and the comment count. | triage, events, list row |
| `?label=bug`, `?assignee=carol`, `?author=bob` and `q=crash` each narrow the list; the URL keeps them across a reload; Open and Closed counts follow. | filters, counts |
| Carol renames #1 inline, comments, edits her comment (marked edited), closes #1 and reopens it. She sees no Close on #2, and the API refuses with 403. Alice deletes bob's comment. | author rules, timeline, Manage delete |
| Carol sees no label form and `POST /labels` is 403 for her. Dave gets 404 on the issue page and the API. Signed out on a public repo, issues are readable and the comment box asks to sign in. | permissions, privacy |

## What can go wrong

| Risk | Handling |
|---|---|
| XSS via titles, bodies, labels or names | Titles, labels and names are Svelte text. Markdown goes through ammonia; autolinks are link events, so pulldown-cmark escapes them. Label colour is checked `^#[0-9a-f]{6}$` in SQL and the API. |
| Private data through references | `#N` resolves only inside the viewed repo, which the viewer already reads. Events store numbers, never titles of other repos. |
| Duplicate or skipped numbers | The single allocator holds the repo row lock until commit; a concurrency test proves it. |
| Cross-repo rows | Composite FKs on `repo_id` (0001) plus `issue_events (repo_id, issue_id)`; PATCH ids are looked up within the repo, so others are 422. |
| Write with a read token | Writes call `auth.require(Action::Write)` on top of the role check. |
| Lost updates on label sets | Row lock plus diff in one transaction. |
| Spam and size | Caps on body, title, `q`, labels and assignees per issue; anonymous can't write. |
| Accepted: `ILIKE` scans one repo's issues | Fine at team scale; a trigram index can come later. |
| Accepted: an assignee who later loses access stays assigned | Shown as is; a triager removes them. |
| Accepted: `@name` reveals whether a username exists | Usernames are already public in URLs. |

## Proof and rollback

Proof is the full gate from the kickoff plus `e2e/issues.spec.ts` against `cargo build --release`, then the lead's Firefox walkthrough. Rollback deploys the phase 3 binary; 0003 only adds a nullable column and a table, which the old binary ignores.
