<script lang="ts">
	import OrgHeader from '#lib/components/OrgHeader.svelte';
	import type { LayoutProps } from './$types';

	let { data, children }: LayoutProps = $props();
</script>

<OrgHeader org={data.org} signedIn={!!data.viewer} />

<div class="mx-auto max-w-6xl px-4 py-8 sm:px-6">
	{@render children()}
</div>
