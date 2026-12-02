<script lang="ts">
	import CommitList from '#lib/components/CommitList.svelte';
	import Pager from '#lib/components/Pager.svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const { owner, name } = $derived(data.repo);
</script>

<svelte:head>
	<title>Commits · #{data.pull.number} {data.pull.title} – {owner}/{name} – kibotos</title>
</svelte:head>

{#if data.commits.length}
	<CommitList {owner} repo={name} commits={data.commits} />
{:else}
	<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
		{data.page > 1 ? 'There are no more commits.' : 'This pull request has no commits.'}
	</p>
{/if}
<Pager current={data.page} more={data.more} />
