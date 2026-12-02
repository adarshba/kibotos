# kibotos

Read `plans/architecture.md` before changing code; it wins over `plans/product-spec.md`. Progress lives in `tasks/todo.md`.

- Never call git2 `Repository::is_empty()`: libgit2 compares HEAD with the host's `init.defaultBranch` (`master` when unset), so it passes on a dev machine and fails on CI. Check for references instead. Run git tests with a clean `HOME` to catch host-config leaks.
- Tests need a Postgres 18. `make setup` starts one in Podman on `127.0.0.1:55432`; to use your own, set `DATABASE_URL` and `KIBOTOS_DATABASE_URL`.
- Browser checks run the Playwright suite on Firefox (`make e2e`).
