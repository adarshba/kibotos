# kibotos

Read `plans/architecture.md` before changing code; it wins over `plans/product-spec.md`. Progress lives in `tasks/todo.md`.

- Browser checks use the Firefox MCP (`mcp__firefox__*`, Firefox Developer Edition on Marionette port 2828). Use `chrome-devtools` only as a fallback after Firefox has failed three times in a row on the same check, and say so in your report; this overrides the global "user's Chrome" rule. Firefox takes one Marionette client at a time, so only one agent drives it at once; others use Playwright's Firefox.
- Subagents run `model: "opus"`, `effort: "high"`; never fable.
- Dev Postgres: `postgres://kibotos:kibotos@127.0.0.1:55432/kibotos` (podman container `kibotos-pg`). Leave every other container alone.
