<script lang="ts">
	import type { Snippet } from 'svelte';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { SSH_PORT } from '#lib/constants.ts';
	import type { Copy, Remote, Repo } from '#lib/types';

	let { repo, children }: { repo: Repo; children: Snippet } = $props();

	let remote: Remote = $state('https');
	let copy: Copy = $state('idle');

	const copyLabels: Record<Copy, string> = {
		idle: 'Copy',
		copied: 'Copied',
		failed: 'Copy failed'
	};

	const url = $derived(
		remote === 'https'
			? `${page.url.origin}/${repo.owner}/${repo.name}.git`
			: `ssh://git@${page.url.hostname}:${SSH_PORT}/${repo.owner}/${repo.name}.git`
	);

	let reset: ReturnType<typeof setTimeout> | undefined;

	const copyUrl = () =>
		Promise.resolve()
			.then(() => navigator.clipboard.writeText(url))
			.then(() => (copy = 'copied'))
			.catch(() => (copy = 'failed'))
			.finally(() => {
				clearTimeout(reset);
				reset = setTimeout(() => (copy = 'idle'), 2000);
			});
</script>

<div class="border-b border-line bg-band">
	<div class="mx-auto max-w-6xl px-4 pt-6 sm:px-6">
		<div class="mb-4 flex flex-col gap-4 md:flex-row md:items-start md:justify-between">
			<div class="min-w-0">
				<h1 class="flex flex-wrap items-baseline gap-x-1 text-2xl font-semibold">
					<a href={resolve('/')} class="rounded-sm font-normal text-muted hover:underline">
						{repo.owner}
					</a>
					<span class="text-muted" aria-hidden="true">/</span>
					<a
						href={resolve('/[owner]/[repo]', { owner: repo.owner, repo: repo.name })}
						class="rounded-sm"
					>
						{repo.name}
					</a>
					{#if repo.visibility === 'private'}
						<span
							class="ml-2 self-center rounded-full border border-line px-2 font-sans text-xs font-semibold text-muted"
						>
							Private
						</span>
					{/if}
				</h1>
				<p class="mt-1 text-muted">{repo.description}</p>
			</div>

			<div class="flex w-full min-w-0 md:w-[30rem]" role="group" aria-label="Clone">
				<div class="flex shrink-0 rounded-l-md border border-r-0 border-line bg-surface text-sm">
					<button
						type="button"
						class="px-2 font-semibold aria-pressed:bg-ink aria-pressed:text-surface"
						aria-pressed={remote === 'https'}
						onclick={() => (remote = 'https')}
					>
						HTTPS
					</button>
					<button
						type="button"
						class="border-l border-line px-2 font-semibold aria-pressed:bg-ink aria-pressed:text-surface"
						aria-pressed={remote === 'ssh'}
						onclick={() => (remote = 'ssh')}
					>
						SSH
					</button>
				</div>
				<input
					readonly
					value={url}
					aria-label="Clone URL"
					class="min-w-0 flex-1 border border-line bg-surface px-2 py-1.5 font-mono text-sm"
					onfocus={(event) => event.currentTarget.select()}
				/>
				<button
					type="button"
					class="flex shrink-0 items-center gap-1 rounded-r-md border border-l-0 border-line bg-surface px-3 text-sm font-semibold text-ink hover:bg-canvas"
					onclick={copyUrl}
				>
					<svg viewBox="0 0 16 16" class="size-4" aria-hidden="true">
						<rect
							x="5"
							y="5"
							width="9"
							height="9"
							rx="1.5"
							fill="none"
							stroke="currentColor"
							stroke-width="1.5"
						/>
						<path
							d="M11 3.5V3a1 1 0 0 0-1-1H3a1 1 0 0 0-1 1v7a1 1 0 0 0 1 1h.5"
							fill="none"
							stroke="currentColor"
							stroke-width="1.5"
						/>
					</svg>
					<span aria-live="polite">{copyLabels[copy]}</span>
				</button>
			</div>
		</div>

		{@render children()}
	</div>
</div>
