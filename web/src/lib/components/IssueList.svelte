<script lang="ts">
	import { issueHref, issuesHref } from '#lib/api.ts';
	import IssueState from '#lib/components/IssueState.svelte';
	import LabelChip from '#lib/components/LabelChip.svelte';
	import { relativeTime } from '#lib/format.ts';
	import type { IssueSummary } from '#lib/types';

	let { owner, repo, issues }: { owner: string; repo: string; issues: IssueSummary[] } = $props();

	const initial = (name: string) => Array.from(name)[0]?.toUpperCase() ?? '?';
</script>

<ul aria-label="Issues" class="divide-y divide-line rounded-md border border-line bg-surface">
	{#each issues as issue (issue.number)}
		<li class="flex gap-3 px-4 py-3">
			<IssueState state={issue.state} class="mt-0.5" />
			<div class="min-w-0 flex-1">
				<p class="flex flex-wrap items-center gap-x-2 gap-y-1">
					<a
						href={issueHref(owner, repo, issue.number)}
						class="rounded-sm font-semibold wrap-anywhere text-ink hover:underline"
					>
						{issue.title}
					</a>
					{#each issue.labels as label (label.id)}
						<LabelChip {label} href={issuesHref(owner, repo, { label: label.name })} />
					{/each}
				</p>
				<p class="mt-0.5 text-sm break-words text-muted">
					#{issue.number}
					{#if issue.state === 'closed' && issue.closed_at}
						closed <time datetime={issue.closed_at}>{relativeTime(issue.closed_at)}</time>
					{:else}
						opened <time datetime={issue.created_at}>{relativeTime(issue.created_at)}</time>
					{/if}
					by
					{#if issue.author}
						<a
							href={issuesHref(owner, repo, { author: issue.author, state: 'all' })}
							class="rounded-sm hover:text-ink hover:underline"
						>
							{issue.author}
						</a>
					{:else}
						a deleted user
					{/if}
					{#if issue.milestone}
						·
						<a
							href={issuesHref(owner, repo, { milestone: issue.milestone.title, state: 'all' })}
							class="rounded-sm hover:text-ink hover:underline"
						>
							<span class="sr-only">Milestone</span>
							{issue.milestone.title}
						</a>
					{/if}
				</p>
			</div>
			<div class="flex shrink-0 items-start gap-3 text-sm text-muted">
				{#if issue.assignees.length}
					<ul class="flex -space-x-1.5" aria-label="Assignees">
						{#each issue.assignees as assignee (assignee)}
							<li
								class="grid size-6 place-items-center rounded-full border-2 border-surface bg-band font-display text-xs font-semibold text-ink"
								title={assignee}
							>
								<span aria-hidden="true">{initial(assignee)}</span>
								<span class="sr-only">{assignee}</span>
							</li>
						{/each}
					</ul>
				{/if}
				{#if issue.comments}
					<a
						href={issueHref(owner, repo, issue.number)}
						class="flex items-center gap-1 rounded-sm hover:text-ink"
						aria-label="{issue.comments} comment{issue.comments === 1 ? '' : 's'}"
					>
						<svg viewBox="0 0 16 16" class="size-4" aria-hidden="true">
							<path
								d="M2.5 3.5h11v7h-6l-3 2.5v-2.5h-2z"
								fill="none"
								stroke="currentColor"
								stroke-width="1.5"
								stroke-linejoin="round"
							/>
						</svg>
						{issue.comments}
					</a>
				{/if}
			</div>
		</li>
	{/each}
</ul>
