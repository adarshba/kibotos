<script lang="ts">
	import { invalidate } from '$app/navigation';
	import { page } from '$app/state';
	import { api, importHref, poll, rerunHref, targetHref } from '#lib/api.ts';
	import Form from '#lib/components/Form.svelte';
	import ImportBadge from '#lib/components/ImportBadge.svelte';
	import Pager from '#lib/components/Pager.svelte';
	import {
		IMPORT_ITEM_KINDS,
		IMPORT_ITEM_STATES,
		IMPORT_POLL_MS,
		IMPORT_STATES
	} from '#lib/constants.ts';
	import { duration, importCounts, relativeTime, starter } from '#lib/format.ts';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const job = $derived(data.detail.job);
	const running = $derived(job.status === 'running');
	const name = $derived(job.repo ? `${job.project}/${job.repo}` : job.project);
	const { done, total } = $derived(job.progress);

	let stopping = $state(false);

	$effect(() => {
		if (!running) return;
		const { query, detail } = data;
		return poll(
			() => api.importJob(detail.job.id, query, page.url),
			detail,
			'kibotos:import',
			IMPORT_POLL_MS
		);
	});

	const cancel = async () => {
		await api.cancelImport(job.id);
		stopping = true;
		await invalidate('kibotos:import');
	};

	const tabs = $derived([
		{
			href: importHref(job.id),
			label: 'All',
			count: Object.values(data.detail.counts).reduce((sum, count) => sum + count, 0),
			current: data.query.status === undefined
		},
		...IMPORT_ITEM_STATES.filter(
			(status) => data.detail.counts[status] || data.query.status === status
		).map((status) => ({
			href: importHref(job.id, { status }),
			label: IMPORT_STATES[status].label,
			count: data.detail.counts[status],
			current: data.query.status === status
		}))
	]);
</script>

<svelte:head>
	<title>Import #{job.id} – {name} – kibotos</title>
</svelte:head>

<article class="flex flex-col gap-8">
	<header class="panel flex flex-col gap-4">
		<div class="flex flex-wrap items-start justify-between gap-3">
			<div class="flex min-w-0 flex-wrap items-center gap-3">
				<h2 class="text-2xl font-semibold break-all">
					Import of <span class="font-mono">{name}</span>
				</h2>
				<ImportBadge status={job.status} class="px-2.5 py-0.5 text-sm" />
			</div>
			{#if running}
				{#if stopping}
					<p class="text-sm text-muted" role="status">Stopping after the current item…</p>
				{:else}
					<Form submit={cancel} class="flex flex-col items-end gap-1">
						{#snippet children(pending)}
							<button type="submit" class="button button-quiet py-1 text-sm" disabled={pending}>
								{pending ? 'Canceling…' : 'Cancel import'}
							</button>
						{/snippet}
					</Form>
				{/if}
			{:else}
				<a href={rerunHref(job)} class="button button-quiet py-1 text-sm">Run again</a>
			{/if}
		</div>

		<dl
			class="grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-2 border-t border-line pt-4 text-sm"
		>
			<dt class="text-muted">From</dt>
			<dd class="font-mono break-all">{job.url}</dd>
			<dt class="text-muted">Started</dt>
			<dd>
				<time datetime={job.created_at}>{relativeTime(job.created_at)}</time>
				{starter(job)}
			</dd>
			{#if job.finished_at}
				<dt class="text-muted">Finished</dt>
				<dd>
					<time datetime={job.finished_at}>{relativeTime(job.finished_at)}</time>
					after {duration(job.created_at, job.finished_at)}
				</dd>
			{/if}
		</dl>

		<div class="flex flex-col gap-1.5">
			<p id="progress-label" class="text-sm">
				{#if total}
					<strong>{done}</strong> of <strong>{total}</strong> items done
				{:else if running}
					Reading the project from Bitbucket…
				{:else}
					No items
				{/if}
			</p>
			<div
				role="progressbar"
				aria-labelledby="progress-label"
				aria-valuemin={0}
				aria-valuemax={total || undefined}
				aria-valuenow={total ? done : undefined}
				class="h-2 overflow-hidden rounded-full bg-band"
			>
				<div
					class={['h-full rounded-full', running ? 'bg-accent' : 'bg-ok']}
					style:width="{total ? Math.min(100, (done / total) * 100) : 0}%"
				></div>
			</div>
		</div>

		{#if job.error}
			<p class="rounded-md border border-danger px-3 py-2 text-sm" role="alert">
				<strong class="text-danger">Failed:</strong>
				<span class="break-words">{job.error}</span>
			</p>
		{:else if job.status === 'interrupted'}
			<p class="rounded-md border border-danger px-3 py-2 text-sm">
				kibotos stopped while this import ran, and the token went with it. Run it again with the
				token: finished items are kept and skipped.
			</p>
		{/if}
	</header>

	<section aria-labelledby="items-heading" class="flex flex-col gap-4">
		<h3 id="items-heading" class="text-xl font-semibold">Report</h3>
		<nav aria-label="Item status" class="overflow-x-auto border-b border-line">
			<ul class="-mb-px flex gap-1 whitespace-nowrap">
				{#each tabs as tab (tab.label)}
					<li>
						<a
							href={tab.href}
							aria-current={tab.current ? 'page' : undefined}
							class="flex items-center gap-2 border-b-3 border-transparent px-3 py-2 text-muted hover:text-ink aria-[current=page]:border-accent aria-[current=page]:font-semibold aria-[current=page]:text-ink"
						>
							{tab.label}
							<span class="badge">{tab.count}</span>
						</a>
					</li>
				{/each}
			</ul>
		</nav>

		{#if data.detail.items.length}
			<ul aria-label="Items" class="divide-y divide-line rounded-md border border-line bg-surface">
				{#each data.detail.items as item (`${item.kind}-${item.key}`)}
					{@const counts = importCounts(item.counts)}
					<li class="flex flex-col gap-1 px-4 py-3">
						<p class="flex flex-wrap items-center gap-x-2 gap-y-1">
							<ImportBadge status={item.status} />
							<span class="text-sm text-muted">{IMPORT_ITEM_KINDS[item.kind]}</span>
							{#if item.target}
								<a
									href={targetHref(item.target)}
									class="rounded-sm font-mono break-all text-ink hover:underline"
								>
									{item.key}
								</a>
							{:else}
								<span class="font-mono break-all">{item.key}</span>
							{/if}
						</p>
						{#if item.reason}
							<p
								class={[
									'text-sm break-words',
									item.status === 'failed' ? 'text-danger' : 'text-text'
								]}
							>
								{item.reason}
							</p>
						{/if}
						{#if counts}
							<p class="text-sm text-muted">{counts}</p>
						{/if}
					</li>
				{/each}
			</ul>
			<Pager current={data.query.page} more={data.detail.more} labels={['Previous', 'Next']} />
		{:else}
			<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
				{data.query.status
					? `No ${IMPORT_STATES[data.query.status].label.toLowerCase()} items.`
					: 'Nothing read from Bitbucket yet.'}
			</p>
		{/if}
	</section>
</article>
