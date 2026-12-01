<script lang="ts">
	import { resolve } from '$app/paths';
	import { compactCount, relativeTime } from '#lib/format.ts';
	import { repos } from '#lib/placeholder.ts';

	let query = $state('');

	const shown = $derived(
		repos.filter((repo) =>
			`${repo.owner}/${repo.name} ${repo.description}`
				.toLowerCase()
				.includes(query.trim().toLowerCase())
		)
	);
</script>

<svelte:head>
	<title>Your repositories – kibotos</title>
</svelte:head>

<div class="mx-auto max-w-6xl px-4 py-8 sm:px-6">
	<div class="mb-6 flex flex-wrap items-end justify-between gap-4">
		<h1 class="text-3xl font-bold">Your repositories</h1>
		<label class="flex w-full flex-col gap-1 text-sm sm:w-72">
			<span class="text-muted">Find a repository</span>
			<input
				type="search"
				bind:value={query}
				class="rounded-md border border-line bg-surface px-3 py-1.5 text-base"
			/>
		</label>
	</div>

	{#if repos.length === 0}
		<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
			No repositories yet.
		</p>
	{:else if shown.length}
		<ul class="divide-y divide-line rounded-md border border-line bg-surface">
			{#each shown as repo (`${repo.owner}/${repo.name}`)}
				<li class="flex flex-col gap-2 px-4 py-4 sm:flex-row sm:items-start sm:justify-between">
					<div class="min-w-0">
						<a
							href={resolve('/[owner]/[repo]', { owner: repo.owner, repo: repo.name })}
							class="rounded-sm font-display text-lg font-semibold text-ink hover:underline"
						>
							<span class="font-normal text-muted">{repo.owner}/</span>{repo.name}
						</a>
						{#if repo.visibility === 'private'}
							<span
								class="ml-2 rounded-full border border-line px-2 text-xs font-semibold text-muted"
							>
								Private
							</span>
						{/if}
						<p class="mt-1 text-muted">{repo.description}</p>
					</div>
					<dl class="flex shrink-0 gap-4 text-sm text-muted">
						<div class="flex gap-1">
							<dt>Issues</dt>
							<dd class="font-semibold text-text">{compactCount(repo.counts.issues)}</dd>
						</div>
						<div class="flex gap-1">
							<dt>Pull requests</dt>
							<dd class="font-semibold text-text">{compactCount(repo.counts.pulls)}</dd>
						</div>
						<div class="flex gap-1">
							<dt class="sr-only">Updated</dt>
							<dd><time datetime={repo.updatedAt}>Updated {relativeTime(repo.updatedAt)}</time></dd>
						</div>
					</dl>
				</li>
			{/each}
		</ul>
	{:else}
		<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
			No repository matches “{query.trim()}”. Clear the search to see all of them.
		</p>
	{/if}
</div>
