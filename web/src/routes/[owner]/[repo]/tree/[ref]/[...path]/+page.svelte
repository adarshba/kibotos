<script lang="ts">
	import { commitsHref, treeHref } from '#lib/api.ts';
	import BlobView from '#lib/components/BlobView.svelte';
	import Breadcrumbs from '#lib/components/Breadcrumbs.svelte';
	import Readme from '#lib/components/Readme.svelte';
	import RefPicker from '#lib/components/RefPicker.svelte';
	import TreeList from '#lib/components/TreeList.svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const { owner, name } = $derived(data.repo);
</script>

<svelte:head>
	<title>{data.path || name} at {data.ref} – {owner}/{name} – kibotos</title>
</svelte:head>

<div class="mb-4 flex flex-wrap items-center gap-3">
	<RefPicker
		refs={data.refs}
		current={data.ref}
		href={(rev: string) => treeHref(owner, name, rev)}
	/>
	<Breadcrumbs
		root={name}
		path={data.path}
		href={(path: string) => treeHref(owner, name, data.ref, path)}
	/>
	<a
		href={commitsHref(owner, name, data.ref, data.path)}
		class="button button-quiet ml-auto py-1 text-sm"
	>
		History<span class="sr-only"> of {data.path || name}</span>
	</a>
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
