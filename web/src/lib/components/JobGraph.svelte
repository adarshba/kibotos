<script lang="ts">
	import { pipelineHref } from '#lib/api.ts';
	import PipelineStatus from '#lib/components/PipelineStatus.svelte';
	import { duration } from '#lib/format.ts';
	import type { Job } from '#lib/types';

	let {
		owner,
		repo,
		pipeline,
		jobs
	}: { owner: string; repo: string; pipeline: number; jobs: Job[] } = $props();

	const stages = $derived(
		[...new Set(jobs.map(({ stage }) => stage))]
			.sort((a, b) => a - b)
			.map((stage) => ({ stage, jobs: jobs.filter((job) => job.stage === stage) }))
	);
</script>

<ol aria-label="Jobs by stage" class="flex flex-col gap-4 overflow-x-auto pb-1 sm:flex-row">
	{#each stages as column, index (column.stage)}
		<li class="flex min-w-0 flex-col gap-2 sm:w-64 sm:shrink-0">
			<h3 class="font-sans text-sm font-semibold text-muted">Stage {index + 1}</h3>
			<ul class="flex flex-col gap-2">
				{#each column.jobs as job (job.id)}
					<li class="rounded-md border border-line bg-surface px-3 py-2">
						<p class="flex items-center gap-2">
							<PipelineStatus status={job.status} compact />
							<a
								href={pipelineHref(owner, repo, pipeline, job.id)}
								class="min-w-0 flex-1 rounded-sm font-semibold break-all text-ink hover:underline"
							>
								{job.name}
							</a>
							{#if job.started_at}
								<span class="shrink-0 font-mono text-xs text-muted">
									{duration(job.started_at, job.finished_at)}
								</span>
							{/if}
						</p>
						{#if job.needs.length}
							<p class="mt-1 pl-6 text-xs break-words text-muted">
								Needs {job.needs.join(', ')}
							</p>
						{/if}
					</li>
				{/each}
			</ul>
		</li>
	{/each}
</ol>
