<script lang="ts">
	import { issuesHref } from '#lib/api.ts';
	import IssueFilters from '#lib/components/IssueFilters.svelte';
	import IssueList from '#lib/components/IssueList.svelte';
	import Pager from '#lib/components/Pager.svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const { owner, name } = $derived(data.repo);
	const usernames = $derived(data.members.map(({ username }) => username));
	const narrowed = $derived(
		data.query.q !== undefined ||
			[data.query.label, data.query.assignee, data.query.author, data.query.milestone].some(
				(value) => value !== undefined
			)
	);
	const total = $derived(data.page.open + data.page.closed);
</script>

<svelte:head>
	<title>Issues – {owner}/{name} – kibotos</title>
</svelte:head>

<h2 id="issues-heading" class="sr-only">Issues</h2>

{#if total === 0 && !narrowed}
	<div class="rounded-md border border-dashed border-line px-4 py-12 text-center">
		<p class="font-display text-lg font-semibold text-ink">No issues yet</p>
		<p class="mt-1 text-muted">
			Issues track bugs, ideas and work to do. Open the first one with New issue.
		</p>
	</div>
{:else}
	<IssueFilters
		{owner}
		repo={name}
		query={data.query}
		counts={{ open: data.page.open, closed: data.page.closed }}
		choices={{
			label: data.labels.map((label) => label.name),
			milestone: data.milestones.map((milestone) => milestone.title),
			author: usernames,
			assignee: usernames
		}}
	/>

	{#if data.page.issues.length}
		<IssueList {owner} repo={name} issues={data.page.issues} />
	{:else}
		<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
			{#if data.query.page > 1}
				There are no more issues.
			{:else if narrowed}
				No {data.query.state === 'all' ? '' : data.query.state} issues match this search.
				<a
					href={issuesHref(owner, name, { state: data.query.state })}
					class="text-ink underline underline-offset-2"
				>
					Clear search and filters
				</a>
			{:else}
				There are no {data.query.state} issues.
			{/if}
		</p>
	{/if}
	<Pager current={data.query.page} more={data.page.more} />
{/if}
