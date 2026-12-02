<script lang="ts">
	import { resolve } from '$app/paths';
	import { atLeast } from '#lib/api.ts';
	import OrgHeader from '#lib/components/OrgHeader.svelte';
	import RepoList from '#lib/components/RepoList.svelte';
	import { relativeTime } from '#lib/format.ts';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const owner = $derived(data.owner);
	const initial = $derived(Array.from(owner.display_name || owner.name)[0]?.toUpperCase() ?? '?');
</script>

<svelte:head>
	<title>{owner.name} – kibotos</title>
</svelte:head>

{#if owner.kind === 'org'}
	<OrgHeader org={owner} signedIn={!!data.viewer} />
	<div class="mx-auto max-w-6xl px-4 py-8 sm:px-6">
		<div class="mb-4 flex flex-wrap items-center justify-between gap-4">
			<h2 class="text-xl font-semibold">Repositories</h2>
			{#if atLeast(owner.role, 'maintainer')}
				<a href={resolve(`/new?owner=${encodeURIComponent(owner.name)}`)} class="button">
					New repository
				</a>
			{/if}
		</div>
		<RepoList
			repos={data.repos}
			page={data.page}
			empty="{owner.name} has no repositories you can see."
		/>
	</div>
{:else}
	<div class="mx-auto max-w-6xl px-4 py-8 sm:px-6">
		<header class="mb-8 flex items-center gap-4">
			<span
				class="grid size-16 shrink-0 place-items-center rounded-full bg-accent font-display text-3xl font-bold text-on-accent"
				aria-hidden="true"
			>
				{initial}
			</span>
			<div class="min-w-0">
				<h1 class="text-3xl font-bold break-words">{owner.display_name || owner.name}</h1>
				<p class="text-muted">
					{#if owner.display_name}<span class="font-mono">{owner.name}</span> ·{/if}
					Joined <time datetime={owner.created_at}>{relativeTime(owner.created_at)}</time>
				</p>
				{#if owner.description}
					<p class="mt-1 break-words">{owner.description}</p>
				{/if}
			</div>
		</header>

		<h2 class="mb-4 text-xl font-semibold">Repositories</h2>
		<RepoList
			repos={data.repos}
			page={data.page}
			empty="{owner.name} has no repositories you can see."
		/>
	</div>
{/if}
