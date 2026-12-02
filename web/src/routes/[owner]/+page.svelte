<script lang="ts">
	import RepoList from '#lib/components/RepoList.svelte';
	import { relativeTime } from '#lib/format.ts';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const profile = $derived(data.profile);
	const initial = $derived(
		Array.from(profile.display_name || profile.username)[0]?.toUpperCase() ?? '?'
	);
</script>

<svelte:head>
	<title>{profile.username} – kibotos</title>
</svelte:head>

<div class="mx-auto max-w-6xl px-4 py-8 sm:px-6">
	<header class="mb-8 flex items-center gap-4">
		<span
			class="grid size-16 shrink-0 place-items-center rounded-full bg-accent font-display text-3xl font-bold text-masthead"
			aria-hidden="true"
		>
			{initial}
		</span>
		<div class="min-w-0">
			<h1 class="text-3xl font-bold break-words">{profile.display_name || profile.username}</h1>
			<p class="text-muted">
				{#if profile.display_name}<span class="font-mono">{profile.username}</span> ·{/if}
				Joined <time datetime={profile.created_at}>{relativeTime(profile.created_at)}</time>
			</p>
		</div>
	</header>

	<h2 class="mb-4 text-xl font-semibold">Repositories</h2>
	<RepoList
		repos={data.repos}
		page={data.page}
		empty="{profile.username} has no repositories you can see."
	/>
</div>
