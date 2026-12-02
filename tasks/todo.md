# kibotos build checklist

Decisions: `plans/architecture.md`.

Done = all phases below merged to `main` through PRs, GitHub CI green, and the Playwright Firefox e2e suite
passing against a release build.

How each phase runs (pstack, `~/.claude/plugins/cache/cursor-plugins/pstack/0.15.50`):
1. Branch `phase-N-<slug>` from `main`.
Every subagent and workflow agent runs `model: "opus"`, `effort: "high"`. Never fable (user's rule).

2. Feature playbook: shape first (architect), then `pstack:poteto-agent` delegates, whose kickoff
   starts with `Read <pstack>/skills/poteto-mode/worker.md before anything else.`. Backend and web run in
   parallel only on disjoint files.
3. `pstack:comment-sicko` pass, then interrogate: three opus-high adversaries, each with a different lens, break the
   branch in worktrees; only findings proven by a rerun survive; a fresh delegate fixes them.
4. Verify in Firefox against the running build.
5. PR titled `type(scope): subject`, body with Why / What changed / Scope / Tradeoffs / Blast Radius /
   Verification. Push `--no-verify`, wait for CI green, squash-merge, tick the box here.

- [x] 0. Starters (#1): Cargo workspace, crates, first migration, `kibotos serve` with `/healthz`, SvelteKit shell embedded, dev scripts, repo CI
- [x] 1. Foundation: signup, login, sessions, tokens, repo create/list/delete, Pagure-style shell
- [x] 2. Git hosting: smart HTTP clone/push with PATs, SSH, hooks, file tree, blob view, raw, README rendering
- [x] 3. History: commit log, commit diff, branches, tags
- [x] 4. Issues: create, comment, close, labels, milestones, assignees, #refs
- [x] 5. Pull requests: compare, inline review, approvals, tasks, merge checks, merge/squash/ff
- [x] 6. Branch permissions and default reviewers, enforced in hooks
- [x] 7. CI: `.kibotos-ci.yml`, queue, runner (docker executor, opt-in process executor), live logs, PR status
- [x] 8. Platform: orgs, teams, webhooks, deploy keys, OpenAPI page, search
- [x] 9. Bitbucket DC importer: projects, repos, PRs with comments, tasks, reviews, branch rules; admin UI + CLI
- [ ] 10. Delivery: container image, compose, backup docs, full Playwright Firefox e2e, final review

## Deferred

- `web/vite.config.ts`: drop the `compilerOptions.runes` override once on Svelte 6, where runes mode is the default.
- Masthead "+New" link has no space or icon between "+" and "New".
- `kibotos serve` against an unmigrated database starts and answers every API call with 500. It should
  refuse to start while migrations are pending (phase 10, with the container entrypoint).
- PR header still reads "wants to merge" after a merge, and merged or declined PRs keep task delete and edit
  controls. Say "merged into" and make the thread read-only once a PR is closed.
- Request bodies ignore unknown JSON fields, so a misspelt field (`description` for `body`, flat
  `required_approvals` instead of `merge_checks`) returns 200 and does nothing. Add `deny_unknown_fields`
  to request types and a test per handler (phase 10 API review).
- No API or UI to delete a branch; phase 3 lists branches only. Add `DELETE /repos/{owner}/{name}/branches/{branch}`
  honouring `no_deletes`/`read_only`, the default-branch guard and PR decline (phase 6 left it out as non-trivial).
- CI checkouts have no `.git`, jobs share no artifacts or caches, images pull without registry auth, and pipelines
  are never pruned. Any runner runs any repo's jobs, and the queue is FIFO across repos (phase 7 accepted these).
- Bitbucket import keeps `attachment:` links and `@"user"` mentions as plain text, and reports group grants,
  `reviewerGroups` and restriction groups instead of mapping them to teams (phase 9 accepted these).
- Import progress reads "2 of 2 items done" at 100% early in a run because the total grows as items are
  found; show it as indeterminate while running. A token rejection doesn't move focus back to the token field.
