<script lang="ts">
	import ProjectHeader from '#lib/components/ProjectHeader.svelte';
	import Tabs from '#lib/components/Tabs.svelte';
	import type { LayoutProps } from './$types';

	let { data, children }: LayoutProps = $props();
</script>

<svelte:head>
	<title>{data.repo.owner}/{data.repo.name} – kibotos</title>
</svelte:head>

<ProjectHeader repo={data.repo} sshPort={data.meta.ssh_port}>
	<Tabs repo={data.repo} />
</ProjectHeader>

<div class="mx-auto max-w-6xl px-4 py-8 sm:px-6">
	{@render children()}
</div>
