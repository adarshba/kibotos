<script lang="ts">
	import RepoList from '#lib/components/RepoList.svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();
</script>

<svelte:head>
	<title>Explore – kibotos</title>
</svelte:head>

<div class="mx-auto max-w-6xl px-4 py-8 sm:px-6">
	<h1 class="mb-6 text-3xl font-bold">Explore</h1>
	<RepoList
		repos={data.repos}
		path="/explore"
		page={data.page}
		empty="There are no repositories you can see yet."
	/>
</div>
