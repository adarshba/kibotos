# kibotos

Read `plans/architecture.md` before changing code; it wins over `plans/product-spec.md`. Progress lives in `tasks/todo.md`.

- Browser checks use the Firefox MCP (`mcp__firefox__*`, Firefox Developer Edition on Marionette port 2828). Use `chrome-devtools` only as a fallback after Firefox has failed three times in a row on the same check, and say so in your report; this overrides the global "user's Chrome" rule. Firefox takes one Marionette client at a time, so only one agent drives it at once; others use Playwright's Firefox.
- Never call git2 `Repository::is_empty()`: libgit2 compares HEAD with the host's `init.defaultBranch` (`master` when unset), so it passes on a dev machine and fails on CI. Check for references instead. Run git tests with a clean `HOME` to catch host-config leaks.
- Subagents run `model: "opus"`, `effort: "high"`; never fable.
- Dev Postgres for agents: `postgres://kibotos:kibotos@127.0.0.1:55433/kibotos`, a native Homebrew Postgres 18 (data `~/.local/share/kibotos/pg18`, start with `pg_ctl -D ~/.local/share/kibotos/pg18 -o "-p 55433 -k /tmp -c listen_addresses=127.0.0.1" -l ~/.local/share/kibotos/pg18.log start`). Leave the Podman VM and its containers alone.
