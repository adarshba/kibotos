<script lang="ts">
	import type { Snippet } from 'svelte';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import CopyButton from '#lib/components/CopyButton.svelte';
	import { httpLabel, remoteUrl } from '#lib/format.ts';
	import type { Remote, RepoDetail } from '#lib/types';

	let { repo, sshPort, children }: { repo: RepoDetail; sshPort: number; children: Snippet } =
		$props();

	let remote: Remote = $state('http');

	const url = $derived(remoteUrl(remote, repo, page.url, sshPort));
</script>

<div class="border-b border-line bg-band">
	<div class="mx-auto max-w-6xl px-4 pt-6 sm:px-6">
		<div class="mb-4 flex flex-col gap-4 md:flex-row md:items-start md:justify-between">
			<div class="min-w-0">
				<h1 class="flex flex-wrap items-baseline gap-x-1 text-2xl font-semibold">
					<span class="font-normal text-muted">{repo.owner}</span>
					<span class="text-muted" aria-hidden="true">/</span>
					<a
						href={resolve('/[owner]/[repo]', { owner: repo.owner, repo: repo.name })}
						class="rounded-sm"
					>
						{repo.name}
					</a>
					{#if repo.visibility === 'private'}
						<span class="badge ml-2 self-center">Private</span>
					{/if}
				</h1>
				{#if repo.description}
					<p class="mt-1 break-words text-muted">{repo.description}</p>
				{/if}
			</div>

			<div class="flex w-full min-w-0 md:w-[30rem]" role="group" aria-label="Clone">
				<div class="flex shrink-0 rounded-l-md border border-r-0 border-line bg-surface text-sm">
					<button
						type="button"
						class="px-2 font-semibold aria-pressed:bg-ink aria-pressed:text-surface"
						aria-pressed={remote === 'http'}
						onclick={() => (remote = 'http')}
					>
						{httpLabel(page.url)}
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
				<CopyButton text={url} label="clone URL" class="rounded-r-md border border-l-0" />
			</div>
		</div>

		{@render children()}
	</div>
</div>
