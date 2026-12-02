<script lang="ts">
	import { page } from '$app/state';

	let {
		current,
		more,
		labels = ['Newer', 'Older']
	}: { current: number; more: boolean; labels?: readonly [string, string] } = $props();

	const at = (number: number) => {
		const url = new URL(page.url.href);
		if (number === 1) url.searchParams.delete('page');
		else url.searchParams.set('page', String(number));
		return `${url.pathname}${url.search}`;
	};
</script>

<!-- eslint-disable svelte/no-navigation-without-resolve -- page.url.pathname is already resolved; only the query changes -->
{#if current > 1 || more}
	<nav aria-label="Pages" class="mt-4 flex justify-between gap-4">
		{#if current > 1}
			<a href={at(current - 1)} rel="prev" class="button button-quiet">{labels[0]}</a>
		{:else}
			<span></span>
		{/if}
		{#if more}
			<a href={at(current + 1)} rel="next" class="button button-quiet">{labels[1]}</a>
		{/if}
	</nav>
{/if}
