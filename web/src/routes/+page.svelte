<script lang="ts">
	import { resolve } from '$app/paths';
	import RepoList from '#lib/components/RepoList.svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();
</script>

<svelte:head>
	<title>{data.viewer ? 'Your repositories' : 'Public repositories'} – kibotos</title>
</svelte:head>

<div class="mx-auto max-w-6xl px-4 py-8 sm:px-6">
	{#if data.viewer}
		<div class="mb-6 flex flex-wrap items-center justify-between gap-4">
			<h1 class="text-3xl font-bold">Your repositories</h1>
			<a href={resolve('/new')} class="button">New repository</a>
		</div>
		<RepoList
			repos={data.repos}
			path="/"
			page={data.page}
			empty="You have no repositories yet. Create one to start pushing code."
		/>
	{:else}
		<div class="mb-6 flex flex-wrap items-center justify-between gap-4">
			<h1 class="text-3xl font-bold">Public repositories</h1>
			<a href={resolve('/login')} class="button">Sign in</a>
		</div>
		<RepoList repos={data.repos} path="/" page={data.page} empty="No public repositories yet." />
	{/if}
</div>
