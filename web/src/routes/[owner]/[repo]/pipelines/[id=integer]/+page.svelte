<script lang="ts">
	import { goto, invalidate } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { api, branchRev, commitHref, pipelineHref, pullHref, treeHref } from '#lib/api.ts';
	import Form from '#lib/components/Form.svelte';
	import JobGraph from '#lib/components/JobGraph.svelte';
	import PipelineStatus from '#lib/components/PipelineStatus.svelte';
	import { TRIGGERS } from '#lib/constants.ts';
	import { duration, relativeTime } from '#lib/format.ts';
	import type { ConfigError } from '#lib/types';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const { owner, name } = $derived(data.repo);
	const pipeline = $derived(data.pipeline);

	const cancel = async () => {
		await api.cancelPipeline(owner, name, pipeline.id);
		await invalidate('kibotos:pipeline');
	};

	const retry = async () => {
		const next = await api.retryPipeline(owner, name, pipeline.id);
		await goto(pipelineHref(owner, name, next.id));
	};

	const where = ({ line, column }: ConfigError) =>
		[line !== null && `line ${line}`, column !== null && `column ${column}`]
			.filter(Boolean)
			.join(', ');

	const ref = 'rounded-sm bg-band px-1.5 font-mono break-all text-text hover:underline';
</script>

<svelte:head>
	<title>Pipeline #{pipeline.id} – {owner}/{name} – kibotos</title>
</svelte:head>

<article class="flex flex-col gap-6">
	<header class="panel flex flex-col gap-4">
		<div class="flex flex-wrap items-start justify-between gap-3">
			<div class="flex min-w-0 flex-wrap items-center gap-3">
				<h2 class="text-2xl font-semibold">Pipeline #{pipeline.id}</h2>
				<PipelineStatus
					status={pipeline.status}
					class="rounded-full border border-current px-2.5 py-0.5 text-sm"
				/>
			</div>
			{#if pipeline.can.cancel || pipeline.can.retry}
				<div class="flex flex-wrap gap-2">
					{#if pipeline.can.cancel}
						<Form submit={cancel}>
							{#snippet children(pending)}
								<button type="submit" class="button button-quiet py-1 text-sm" disabled={pending}>
									{pending ? 'Canceling…' : 'Cancel'}
								</button>
							{/snippet}
						</Form>
					{/if}
					{#if pipeline.can.retry}
						<Form submit={retry}>
							{#snippet children(pending)}
								<button type="submit" class="button py-1 text-sm" disabled={pending}>
									{pending ? 'Starting…' : 'Retry'}
								</button>
							{/snippet}
						</Form>
					{/if}
				</div>
			{/if}
		</div>
		<dl
			class="grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-2 border-t border-line pt-4 text-sm"
		>
			<dt class="text-muted">{pipeline.pull !== null ? 'Pull request' : 'Branch'}</dt>
			<dd class="min-w-0">
				{#if pipeline.pull !== null}
					<a href={pullHref(owner, name, pipeline.pull)} class={ref}>#{pipeline.pull}</a>
				{:else if pipeline.branch !== null}
					<a href={treeHref(owner, name, branchRev(pipeline.branch))} class={ref}>
						{pipeline.branch}
					</a>
				{:else}
					<code class="font-mono break-all">{pipeline.ref}</code>
				{/if}
			</dd>
			<dt class="text-muted">Commit</dt>
			<dd>
				<a
					href={commitHref(owner, name, pipeline.commit_sha)}
					class="rounded-sm font-mono text-ink hover:underline"
				>
					{pipeline.commit_sha.slice(0, 7)}
				</a>
			</dd>
			<dt class="text-muted">Trigger</dt>
			<dd>
				{TRIGGERS[pipeline.trigger]}
				{#if pipeline.actor}
					by
					<a
						href={resolve('/[owner]', { owner: pipeline.actor })}
						class="rounded-sm font-semibold text-ink hover:underline"
					>
						{pipeline.actor}
					</a>
				{/if}
				· <time datetime={pipeline.created_at}>{relativeTime(pipeline.created_at)}</time>
			</dd>
			{#if pipeline.started_at}
				<dt class="text-muted">Duration</dt>
				<dd class="font-mono">{duration(pipeline.started_at, pipeline.finished_at)}</dd>
			{/if}
		</dl>
	</header>

	{#if pipeline.config_errors?.length}
		<section aria-labelledby="config-heading" class="panel border-danger">
			<h3 id="config-heading" class="text-lg font-semibold text-danger">Configuration error</h3>
			<p class="mt-1 mb-3 text-sm text-muted">
				<code class="font-mono">.kibotos-ci.yml</code> at this commit can’t run. Fix it and push again.
			</p>
			<ul class="flex flex-col gap-1 font-mono text-sm break-words">
				{#each pipeline.config_errors as problem, index (index)}
					<li>
						{#if where(problem)}<span class="text-muted">{where(problem)}:</span>{/if}
						{#if problem.path}<span class="font-semibold">{problem.path}:</span>{/if}
						{problem.message}
					</li>
				{/each}
			</ul>
		</section>
	{/if}

	{#if pipeline.jobs.length}
		<section aria-labelledby="jobs-heading" class="flex flex-col gap-3">
			<h3 id="jobs-heading" class="text-lg font-semibold">Jobs</h3>
			<JobGraph {owner} repo={name} pipeline={pipeline.id} jobs={pipeline.jobs} />
		</section>
	{/if}
</article>
