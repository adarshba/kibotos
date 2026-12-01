<script lang="ts">
	import { treeHref } from '#lib/api.ts';
	import BlobView from '#lib/components/BlobView.svelte';
	import Readme from '#lib/components/Readme.svelte';
	import RefPicker from '#lib/components/RefPicker.svelte';
	import TreeList from '#lib/components/TreeList.svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const { owner, name } = $derived(data.repo);

	const crumbs = $derived(
		data.path
			.split('/')
			.filter(Boolean)
			.map((segment, index, segments) => ({
				segment,
				href: treeHref(owner, name, data.ref, segments.slice(0, index + 1).join('/'))
			}))
	);
</script>

<svelte:head>
	<title>{data.path || name} at {data.ref} – {owner}/{name} – kibotos</title>
</svelte:head>

<div class="mb-4 flex flex-wrap items-center gap-3">
	<RefPicker {owner} repo={name} refs={data.refs} current={data.ref} />
	<nav aria-label="Path" class="min-w-0">
		<ol class="flex flex-wrap items-center gap-x-1 font-mono text-sm break-all">
			<li>
				<a
					href={treeHref(owner, name, data.ref)}
					aria-current={crumbs.length ? undefined : 'page'}
					class="rounded-sm font-semibold text-ink hover:underline aria-[current=page]:no-underline"
				>
					{name}
				</a>
			</li>
			{#each crumbs as crumb, index (crumb.href)}
				<li class="flex items-center gap-x-1">
					<span class="text-muted" aria-hidden="true">/</span>
					{#if index === crumbs.length - 1}
						<span aria-current="page" class="font-semibold">{crumb.segment}</span>
					{:else}
						<a href={crumb.href} class="rounded-sm text-ink hover:underline">{crumb.segment}</a>
					{/if}
				</li>
			{/each}
		</ol>
	</nav>
</div>

{#if data.contents.kind === 'tree'}
	<TreeList {owner} repo={name} ref={data.ref} tree={data.contents} />
	{#if data.contents.readme}
		<div class="mt-6">
			<Readme {owner} repo={name} ref={data.ref} readme={data.contents.readme} />
		</div>
	{/if}
{:else}
	<BlobView {owner} repo={name} blob={data.contents} />
{/if}
