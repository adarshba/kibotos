<script lang="ts">
	import { commitsHref, treeHref } from '#lib/api.ts';
	import Breadcrumbs from '#lib/components/Breadcrumbs.svelte';
	import CommitList from '#lib/components/CommitList.svelte';
	import Pager from '#lib/components/Pager.svelte';
	import RefPicker from '#lib/components/RefPicker.svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const { owner, name } = $derived(data.repo);
</script>

<svelte:head>
	<title>
		Commits{data.path ? ` to ${data.path}` : ''} on {data.ref} – {owner}/{name} – kibotos
	</title>
</svelte:head>

{#if data.refs}
	<div class="mb-6 flex flex-wrap items-center gap-3">
		<RefPicker
			refs={data.refs}
			current={data.ref}
			href={(rev: string) => commitsHref(owner, name, rev, data.path)}
		/>
		<Breadcrumbs
			root={name}
			path={data.path}
			href={(path: string) => commitsHref(owner, name, data.ref, path)}
		/>
		{#if data.exists}
			<a
				href={treeHref(owner, name, data.ref, data.path)}
				class="button button-quiet ml-auto py-1 text-sm"
			>
				Browse files<span class="sr-only"> at {data.ref}</span>
			</a>
		{/if}
	</div>

	{#if data.commits.length}
		<CommitList {owner} repo={name} commits={data.commits} />
	{:else if data.page > 1}
		<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
			There are no more commits.
		</p>
	{:else}
		<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
			No commit on <code class="font-mono">{data.ref}</code> changes
			<code class="font-mono">{data.path}</code>.
		</p>
	{/if}
	<Pager current={data.page} more={data.more} />
{:else}
	<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
		There are no commits yet. Push to
		<code class="font-mono">{data.repo.default_branch}</code> to see its history here.
	</p>
{/if}
