<script lang="ts">
	import { resolve } from '$app/paths';
	import RepoList from '#lib/components/RepoList.svelte';
	import { ORG_ROLES } from '#lib/constants.ts';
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
		<div class="grid gap-8 lg:grid-cols-[minmax(0,1fr)_16rem]">
			<div class="min-w-0">
				<RepoList
					repos={data.repos}
					page={data.page}
					empty="You have no repositories yet. Create one to start pushing code."
				/>
			</div>
			<aside aria-labelledby="orgs-heading" class="flex flex-col gap-3">
				<h2 id="orgs-heading" class="font-sans text-sm font-semibold text-muted">
					Your organizations
				</h2>
				{#if data.orgs.length}
					<ul class="flex flex-col gap-1">
						{#each data.orgs as { org, role } (org.name)}
							<li class="flex items-center justify-between gap-2">
								<a
									href={resolve('/[owner]', { owner: org.name })}
									class="min-w-0 rounded-sm font-semibold break-words text-ink hover:underline"
								>
									{org.display_name || org.name}
								</a>
								<span class="badge">
									{ORG_ROLES.find((option) => option.role === role)?.label}
								</span>
							</li>
						{/each}
					</ul>
				{:else}
					<p class="text-sm text-muted">You aren’t in any organization yet.</p>
				{/if}
				<a href={resolve('/orgs/new')} class="button button-quiet self-start py-1 text-sm">
					New organization
				</a>
			</aside>
		</div>
	{:else}
		<div class="mb-6 flex flex-wrap items-center justify-between gap-4">
			<h1 class="text-3xl font-bold">Public repositories</h1>
			<a href={resolve('/login')} class="button">Sign in</a>
		</div>
		<RepoList repos={data.repos} page={data.page} empty="No public repositories yet." />
	{/if}
</div>
