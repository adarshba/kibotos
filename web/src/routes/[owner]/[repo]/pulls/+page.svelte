<script lang="ts">
	import { compareHref, loginHref, pullsHref } from '#lib/api.ts';
	import Pager from '#lib/components/Pager.svelte';
	import PullFilters from '#lib/components/PullFilters.svelte';
	import PullList from '#lib/components/PullList.svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const { owner, name } = $derived(data.repo);
	const narrowed = $derived(data.query.author !== undefined || data.query.reviewer !== undefined);
	const total = $derived(data.page.open + data.page.merged + data.page.declined);
	const create = $derived(compareHref(owner, name));
</script>

<svelte:head>
	<title>Pull requests – {owner}/{name} – kibotos</title>
</svelte:head>

<div class="mb-6 flex flex-wrap items-center justify-between gap-3">
	<h2 id="pulls-heading" class="text-xl font-semibold">Pull requests</h2>
	{#if !data.repo.empty}
		<a
			href={data.viewer ? create : loginHref({ pathname: create, search: '' })}
			class="button py-1.5"
		>
			New pull request
		</a>
	{/if}
</div>

{#if total === 0 && !narrowed}
	<div class="rounded-md border border-dashed border-line px-4 py-12 text-center">
		<p class="font-display text-lg font-semibold text-ink">No pull requests yet</p>
		<p class="mt-1 text-muted">
			A pull request asks for a branch to be reviewed and merged into another. Push a branch, then
			open one with New pull request.
		</p>
	</div>
{:else}
	<PullFilters
		{owner}
		repo={name}
		query={data.query}
		counts={{ open: data.page.open, merged: data.page.merged, declined: data.page.declined }}
		people={data.members.map(({ username }) => username)}
	/>

	{#if data.page.pulls.length}
		<PullList {owner} repo={name} pulls={data.page.pulls} />
	{:else}
		<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
			{#if data.query.page > 1}
				There are no more pull requests.
			{:else if narrowed}
				No {data.query.state === 'all' ? '' : data.query.state} pull requests match these filters.
				<a
					href={pullsHref(owner, name, { state: data.query.state })}
					class="text-ink underline underline-offset-2"
				>
					Clear filters
				</a>
			{:else}
				There are no {data.query.state} pull requests.
			{/if}
		</p>
	{/if}
	<Pager current={data.query.page} more={data.page.more} />
{/if}
