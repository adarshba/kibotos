<script lang="ts">
	import { refreshAll } from '$app/navigation';
	import { api, pullChange } from '#lib/api.ts';
	import PullHeader from '#lib/components/PullHeader.svelte';
	import { PULL_WATCH_MS } from '#lib/constants.ts';
	import type { Pull, PullChange } from '#lib/types';
	import type { LayoutProps } from './$types';

	let { data, children }: LayoutProps = $props();

	let latest: Pick<Pull, 'state' | 'head_sha'> | undefined = $state();

	const change = $derived(latest && pullChange(data.pull, latest));

	const notices: Record<PullChange, string> = {
		pushed: 'New commits were pushed.',
		merged: 'This pull request was merged.',
		declined: 'This pull request was declined.'
	};

	const open = $derived(data.pull.state === 'open');
	const owner = $derived(data.repo.owner);
	const name = $derived(data.repo.name);
	const number = $derived(data.pull.number);

	$effect(() => {
		latest = undefined;
		if (!open) return;
		const watched = [owner, name, number] as const;
		const check = () => {
			if (document.visibilityState !== 'visible') return;
			api.pull(...watched).then(
				({ state, head_sha }) => (latest = { state, head_sha }),
				() => undefined
			);
		};
		const timer = setInterval(check, PULL_WATCH_MS);
		document.addEventListener('visibilitychange', check);
		return () => {
			clearInterval(timer);
			document.removeEventListener('visibilitychange', check);
		};
	});

	const reload = async () => {
		await refreshAll();
		latest = undefined;
	};
</script>

<svelte:head>
	<title>#{data.pull.number} {data.pull.title} – {data.repo.owner}/{data.repo.name} – kibotos</title
	>
</svelte:head>

<div role="status">
	{#if change}
		<p
			class="mb-4 flex flex-wrap items-center justify-between gap-3 rounded-md border border-accent bg-surface px-4 py-3"
		>
			<span class="font-semibold">{notices[change]}</span>
			<button type="button" class="button py-1" onclick={reload}>Reload</button>
		</p>
	{/if}
</div>

<PullHeader
	owner={data.repo.owner}
	repo={data.repo.name}
	pull={data.pull}
	files={data.diff.changed}
	branches={data.branches}
/>

{@render children()}
