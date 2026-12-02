<script lang="ts">
	import { commitHref, pipelineHref, treeHref } from '#lib/api.ts';
	import CopyButton from '#lib/components/CopyButton.svelte';
	import PipelineStatus from '#lib/components/PipelineStatus.svelte';
	import { byDay, relativeTime } from '#lib/format.ts';
	import type { CommitSummary, ListedCommit } from '#lib/types';

	let {
		owner,
		repo,
		commits
	}: { owner: string; repo: string; commits: (CommitSummary | ListedCommit)[] } = $props();

	const days = $derived(byDay(commits));

	const initial = (name: string) => Array.from(name.trim())[0]?.toUpperCase() ?? '?';
</script>

<div class="flex flex-col gap-6">
	{#each days as group (group.commits[0]?.sha)}
		<section aria-labelledby="day-{group.commits[0]?.sha}">
			<h2 id="day-{group.commits[0]?.sha}" class="mb-2 font-sans text-sm font-semibold text-muted">
				Commits on {group.label}
			</h2>
			<ul class="divide-y divide-line rounded-md border border-line bg-surface">
				{#each group.commits as commit (commit.sha)}
					<li class="flex flex-col gap-3 px-4 py-3 sm:flex-row sm:items-center">
						<div class="flex min-w-0 flex-1 items-start gap-3">
							<span
								aria-hidden="true"
								class="grid size-8 shrink-0 place-items-center rounded-full bg-band font-display font-semibold text-ink"
							>
								{initial(commit.author.name)}
							</span>
							<div class="min-w-0">
								<a
									href={commitHref(owner, repo, commit.sha)}
									class="rounded-sm font-semibold break-words text-ink hover:underline"
								>
									{commit.subject || 'No commit message'}
								</a>
								<p class="text-sm break-words text-muted">
									{commit.author.name} ·
									<time datetime={commit.committer.time} title={commit.committer.time}>
										{relativeTime(commit.committer.time)}
									</time>
								</p>
							</div>
						</div>
						<div class="flex shrink-0 items-stretch gap-2 pl-11 sm:pl-0">
							{#if 'pipeline' in commit && commit.pipeline}
								<PipelineStatus
									status={commit.pipeline.status}
									href={pipelineHref(owner, repo, commit.pipeline.id)}
									label="Pipeline #{commit.pipeline.id}"
									compact
									class="px-1"
								/>
							{/if}
							<div class="flex overflow-hidden rounded-md border border-line">
								<a
									href={commitHref(owner, repo, commit.sha)}
									class="px-2 py-1 font-mono text-sm text-ink hover:bg-band"
									aria-hidden="true"
									tabindex="-1"
								>
									{commit.short}
								</a>
								<CopyButton text={commit.sha} label="full SHA of {commit.short}" class="border-l" />
							</div>
							<a href={treeHref(owner, repo, commit.sha)} class="button button-quiet py-1 text-sm">
								Browse files<span class="sr-only"> at {commit.short}</span>
							</a>
						</div>
					</li>
				{/each}
			</ul>
		</section>
	{/each}
</div>
