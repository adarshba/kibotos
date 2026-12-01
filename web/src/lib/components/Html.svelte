<script lang="ts">
	import type { SafeHtml } from '#lib/types';

	let {
		html,
		tag = 'div',
		class: classes
	}: { html: SafeHtml; tag?: 'div' | 'code'; class?: string } = $props();
</script>

<svelte:element this={tag} class={classes}>
	<!-- eslint-disable-next-line svelte/no-at-html-tags -- SafeHtml is sanitised by ammonia or escaped by syntect on the server -->
	{@html html}
</svelte:element>
