<script lang="ts">
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();
</script>

<svelte:head>
	<title>{data.section.label} – {data.repo.owner}/{data.repo.name} – kibotos</title>
</svelte:head>

<div class="rounded-md border border-dashed border-line px-4 py-12 text-center">
	<h2 class="text-xl font-semibold">{data.section.label}</h2>
	<p class="mt-2 text-muted">This page arrives once the server API is wired in.</p>
</div>
