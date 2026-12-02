<script lang="ts">
	import { resolve } from '$app/paths';
	import { commitHref, pipelineHref, pipelinesHref, pullHref } from '#lib/api.ts';
	import PipelineStatus from '#lib/components/PipelineStatus.svelte';
	import { TRIGGERS } from '#lib/constants.ts';
	import { duration, relativeTime } from '#lib/format.ts';
	import type { PipelineSummary } from '#lib/types';

	let { owner, repo, pipelines }: { owner: string; repo: string; pipelines: PipelineSummary[] } =
		$props();

	const ref = 'rounded-sm bg-band px-1.5 font-mono text-sm break-all text-text hover:underline';
</script>

<ul aria-label="Pipelines" class="divide-y divide-line rounded-md border border-line bg-surface">
	{#each pipelines as pipeline (pipeline.id)}
		<li class="flex flex-col gap-2 px-4 py-3 sm:flex-row sm:items-center sm:gap-4">
			<div class="flex min-w-0 flex-1 items-start gap-3">
				<PipelineStatus status={pipeline.status} compact class="mt-0.5" />
				<div class="min-w-0 flex-1">
					<p class="flex flex-wrap items-center gap-x-2 gap-y-1">
						<a
							href={pipelineHref(owner, repo, pipeline.id)}
							class="rounded-sm font-semibold text-ink hover:underline"
						>
							Pipeline #{pipeline.id}
						</a>
						{#if pipeline.pull !== null}
							<a href={pullHref(owner, repo, pipeline.pull)} class={ref}>
								<span class="sr-only">Pull request </span>#{pipeline.pull}
							</a>
						{:else if pipeline.branch !== null}
							<a
								href={pipelinesHref(owner, repo, { ref: pipeline.ref })}
								class={ref}
								title="Pipelines on {pipeline.branch}"
							>
								{pipeline.branch}
							</a>
						{/if}
						<a
							href={commitHref(owner, repo, pipeline.commit_sha)}
							class="rounded-sm font-mono text-sm text-ink hover:underline"
						>
							<span class="sr-only">Commit </span>{pipeline.commit_sha.slice(0, 7)}
						</a>
					</p>
					<p class="mt-0.5 text-sm break-words text-muted">
						{TRIGGERS[pipeline.trigger]}
						{#if pipeline.actor}
							by
							<a
								href={resolve('/[owner]', { owner: pipeline.actor })}
								class="rounded-sm hover:text-ink hover:underline"
							>
								{pipeline.actor}
							</a>
						{/if}
						· <time datetime={pipeline.created_at}>{relativeTime(pipeline.created_at)}</time>
					</p>
				</div>
			</div>
			<p class="flex shrink-0 items-center gap-2 pl-7 text-sm text-muted sm:pl-0">
				{#if pipeline.started_at}
					<svg viewBox="0 0 16 16" class="size-4" aria-hidden="true">
						<g fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round">
							<circle cx="8" cy="9" r="5.25" />
							<path d="M8 6.5V9M6.5 2h3" />
						</g>
					</svg>
					<span class="sr-only">Duration</span>
					<span class="font-mono">{duration(pipeline.started_at, pipeline.finished_at)}</span>
				{/if}
			</p>
		</li>
	{/each}
</ul>
