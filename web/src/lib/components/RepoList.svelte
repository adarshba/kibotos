<script lang="ts">
	import { resolve } from '$app/paths';
	import { PAGE_SIZE } from '#lib/constants.ts';
	import { relativeTime } from '#lib/format.ts';
	import type { Repo } from '#lib/types';

	let {
		repos,
		path,
		page,
		empty
	}: { repos: Repo[]; path: '/' | '/explore'; page: number; empty: string } = $props();

	let query = $state('');

	const shown = $derived(
		repos.filter((repo) =>
			`${repo.owner}/${repo.name} ${repo.description}`
				.toLowerCase()
				.includes(query.trim().toLowerCase())
		)
	);
</script>

{#if repos.length === 0 && page === 1}
	<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
		{empty}
	</p>
{:else}
	<label class="mb-4 flex w-full flex-col gap-1 text-sm sm:w-72">
		<span class="text-muted">Filter this page</span>
		<input type="search" bind:value={query} class="input py-1.5" />
	</label>

	{#if shown.length}
		<ul class="divide-y divide-line rounded-md border border-line bg-surface">
			{#each shown as repo (repo.id)}
				<li class="flex flex-col gap-2 px-4 py-4 sm:flex-row sm:items-start sm:justify-between">
					<div class="min-w-0">
						<a
							href={resolve('/[owner]/[repo]', { owner: repo.owner, repo: repo.name })}
							class="rounded-sm font-display text-lg font-semibold break-words text-ink hover:underline"
						>
							<span class="font-normal text-muted">{repo.owner}/</span>{repo.name}
						</a>
						{#if repo.visibility === 'private'}
							<span class="badge ml-2">Private</span>
						{/if}
						{#if repo.description}
							<p class="mt-1 break-words text-muted">{repo.description}</p>
						{/if}
					</div>
					<p class="shrink-0 text-sm text-muted">
						<time datetime={repo.updated_at}>Updated {relativeTime(repo.updated_at)}</time>
					</p>
				</li>
			{/each}
		</ul>
	{:else if repos.length}
		<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
			No repository on this page matches “{query.trim()}”.
		</p>
	{:else}
		<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
			There are no more repositories.
		</p>
	{/if}

	{#if page > 1 || repos.length === PAGE_SIZE}
		<nav aria-label="Pages" class="mt-4 flex justify-between gap-4">
			{#if page > 1}
				<a href={resolve(`${path}?page=${page - 1}`)} class="button button-quiet">
					Previous page
				</a>
			{:else}
				<span></span>
			{/if}
			{#if repos.length === PAGE_SIZE}
				<a href={resolve(`${path}?page=${page + 1}`)} class="button button-quiet"> Next page </a>
			{/if}
		</nav>
	{/if}
{/if}
