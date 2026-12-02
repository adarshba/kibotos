<script lang="ts">
	import { invalidate } from '$app/navigation';
	import { api, pipelineHref } from '#lib/api.ts';
	import Form from '#lib/components/Form.svelte';
	import JobLog from '#lib/components/JobLog.svelte';
	import PipelineStatus from '#lib/components/PipelineStatus.svelte';
	import { JOB_STATES } from '#lib/constants.ts';
	import { duration, relativeTime } from '#lib/format.ts';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const { owner, name } = $derived(data.repo);
	const pipeline = $derived(data.pipeline);
	const job = $derived(data.job);

	const refresh = () => invalidate('kibotos:pipeline');

	const cancel = async () => {
		await api.cancelPipeline(owner, name, pipeline.id);
		await refresh();
	};

	const minutes = (seconds: number) =>
		seconds % 60 ? `${seconds} seconds` : `${seconds / 60} minute${seconds === 60 ? '' : 's'}`;
</script>

<svelte:head>
	<title>{job.name} · Pipeline #{pipeline.id} – {owner}/{name} – kibotos</title>
</svelte:head>

<article class="flex flex-col gap-6">
	<header class="panel flex flex-col gap-4">
		<nav aria-label="Breadcrumb" class="text-sm">
			<a
				href={pipelineHref(owner, name, pipeline.id)}
				class="inline-flex items-center gap-2 rounded-sm text-ink hover:underline"
			>
				<PipelineStatus status={pipeline.status} compact />
				Pipeline #{pipeline.id}
			</a>
		</nav>
		<div class="flex flex-wrap items-start justify-between gap-3">
			<div class="flex min-w-0 flex-wrap items-center gap-3">
				<h2 class="min-w-0 text-2xl font-semibold break-all">{job.name}</h2>
				<PipelineStatus
					status={job.status}
					class="rounded-full border border-current px-2.5 py-0.5 text-sm"
				/>
			</div>
			{#if pipeline.can.cancel && !JOB_STATES[job.status].finished}
				<Form submit={cancel}>
					{#snippet children(pending)}
						<button type="submit" class="button button-quiet py-1 text-sm" disabled={pending}>
							{pending ? 'Canceling…' : 'Cancel pipeline'}
						</button>
					{/snippet}
				</Form>
			{/if}
		</div>
		<dl
			class="grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-2 border-t border-line pt-4 text-sm"
		>
			<dt class="text-muted">Image</dt>
			<dd><code class="font-mono break-all">{job.image}</code></dd>
			{#if job.needs.length}
				<dt class="text-muted">Needs</dt>
				<dd class="flex flex-wrap gap-x-3">
					{#each job.needs as need (need)}
						{@const upstream = pipeline.jobs.find((other) => other.name === need)}
						{#if upstream}
							<a
								href={pipelineHref(owner, name, pipeline.id, upstream.id)}
								class="inline-flex items-center gap-1 rounded-sm text-ink hover:underline"
							>
								<PipelineStatus status={upstream.status} compact />
								{need}
							</a>
						{:else}
							<span>{need}</span>
						{/if}
					{/each}
				</dd>
			{/if}
			{#if job.runner}
				<dt class="text-muted">Runner</dt>
				<dd class="break-all">
					{job.runner}
					{#if job.attempt > 1}<span class="text-muted">· attempt {job.attempt}</span>{/if}
				</dd>
			{/if}
			{#if job.started_at}
				<dt class="text-muted">Started</dt>
				<dd>
					<time datetime={job.started_at}>{relativeTime(job.started_at)}</time>
					· <span class="font-mono">{duration(job.started_at, job.finished_at)}</span>
				</dd>
			{/if}
			{#if job.exit_code !== null}
				<dt class="text-muted">Exit code</dt>
				<dd class="font-mono">{job.exit_code}</dd>
			{/if}
			<dt class="text-muted">Timeout</dt>
			<dd>{minutes(job.timeout_secs)}</dd>
		</dl>
	</header>

	<JobLog {owner} repo={name} job={job.id} status={job.status} onfinish={refresh} />
</article>
