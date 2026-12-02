<script lang="ts">
	import { resolve } from '$app/paths';
	import { SOURCE_URL } from '#lib/constants.ts';
	import type { Health } from '#lib/types';

	let health: Health = $state('checking');

	const labels: Record<Health, string> = {
		checking: 'Checking server',
		up: 'Server reachable',
		down: 'Server unreachable'
	};

	$effect(() => {
		const abort = new AbortController();
		fetch('/healthz', { signal: abort.signal })
			.then((response) => (health = response.ok ? 'up' : 'down'))
			.catch(() => {
				if (!abort.signal.aborted) health = 'down';
			});
		return () => abort.abort();
	});
</script>

<footer class="mt-16 border-t border-line">
	<div
		class="mx-auto flex max-w-6xl flex-wrap items-center justify-between gap-3 px-4 py-6 text-sm text-muted sm:px-6"
	>
		<p>
			<span class="font-display font-bold text-ink">kibotos</span> is open source.
			<a href={SOURCE_URL} rel="external" class="text-ink underline underline-offset-2">
				Read the source
			</a>
			·
			<a href={resolve('/help/api')} class="text-ink underline underline-offset-2">API</a>
		</p>
		<p class="flex items-center gap-2" role="status">
			<span
				class={[
					'size-2.5 rounded-full',
					health === 'checking' && 'animate-pulse bg-muted',
					health === 'up' && 'bg-ok',
					health === 'down' && 'bg-danger'
				]}
				aria-hidden="true"
			></span>
			{labels[health]}
		</p>
	</div>
</footer>
