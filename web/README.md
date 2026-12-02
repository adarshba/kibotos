# kibotos web

The kibotos UI: SvelteKit, Svelte 5 runes, Tailwind v4, built as a static SPA that the server embeds.

```sh
bun install
bun run dev      # proxies /api, /healthz and /readyz to $KIBOTOS_BIND (default 127.0.0.1:3000)
bun run build    # writes build/, with index.html as the SPA fallback
bun run check && bun run lint && bun run test
bun run test:e2e # Playwright Firefox against ../target/release/kibotos (or $KIBOTOS_BIN) on 127.0.0.1:38110, SSH on 38122,
                 # mock Bitbucket (examples/mock_bitbucket beside it; `make e2e` builds both) on 38160
```

`src/lib/api.ts` is the only module that talks to the server. Wire types are generated into `src/lib/types/api.ts` and named in `src/lib/types/index.ts`.
