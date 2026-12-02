<script lang="ts">
	import PullHeader from '#lib/components/PullHeader.svelte';
	import type { LayoutProps } from './$types';

	let { data, children }: LayoutProps = $props();
</script>

<svelte:head>
	<title>#{data.pull.number} {data.pull.title} – {data.repo.owner}/{data.repo.name} – kibotos</title
	>
</svelte:head>

<PullHeader
	owner={data.repo.owner}
	repo={data.repo.name}
	pull={data.pull}
	files={data.diff.changed}
/>

{@render children()}
