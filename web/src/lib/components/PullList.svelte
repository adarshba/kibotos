<script lang="ts">
	import { pullHref, pullsHref } from '#lib/api.ts';
	import Attribution from '#lib/components/Attribution.svelte';
	import PullState from '#lib/components/PullState.svelte';
	import { REVIEW_STATES } from '#lib/constants.ts';
	import { relativeTime } from '#lib/format.ts';
	import type { PullSummary } from '#lib/types';

	let { owner, repo, pulls }: { owner: string; repo: string; pulls: PullSummary[] } = $props();

	const initial = (name: string) => Array.from(name)[0]?.toUpperCase() ?? '?';
</script>

<ul
	aria-label="Pull requests"
	class="divide-y divide-line rounded-md border border-line bg-surface"
>
	{#each pulls as pull (pull.number)}
		<li class="flex flex-col gap-2 px-4 py-3 sm:flex-row sm:gap-3">
			<div class="flex min-w-0 flex-1 gap-3">
				<PullState state={pull.state} class="mt-0.5" />
				<div class="min-w-0 flex-1">
					<p class="flex flex-wrap items-center gap-x-2 gap-y-1">
						<a
							href={pullHref(owner, repo, pull.number)}
							class="rounded-sm font-semibold wrap-anywhere text-ink hover:underline"
						>
							{pull.title}
						</a>
						{#if pull.draft}
							<span class="badge">Draft</span>
						{/if}
					</p>
					<p class="mt-0.5 text-sm break-words text-muted">
						#{pull.number}
						<span class="font-mono break-all">{pull.source}</span>
						<span aria-hidden="true">→</span><span class="sr-only">into</span>
						<span class="font-mono break-all">{pull.target}</span>
						· opened <time datetime={pull.created_at}>{relativeTime(pull.created_at)}</time>
						by
						<Attribution
							name={pull.author}
							external={pull.external_author}
							href={(author: string) => pullsHref(owner, repo, { author, state: 'all' })}
							deleted="a deleted user"
							class="hover:text-ink"
						/>
					</p>
				</div>
			</div>
			<div class="flex shrink-0 items-start gap-3 pl-7 text-sm text-muted sm:pl-0">
				{#if pull.reviewers.length}
					<ul class="flex -space-x-1.5" aria-label="Reviewers">
						{#each pull.reviewers as reviewer (reviewer.username)}
							<li
								class={[
									'grid size-6 place-items-center rounded-full border-2 bg-band font-display text-xs font-semibold text-ink',
									reviewer.state === 'approved' && 'border-ok',
									reviewer.state === 'needs_work' && 'border-accent',
									reviewer.state === 'pending' && 'border-surface'
								]}
								title="{reviewer.username}: {REVIEW_STATES[reviewer.state]}"
							>
								<span aria-hidden="true">{initial(reviewer.username)}</span>
								<span class="sr-only">{reviewer.username}, {REVIEW_STATES[reviewer.state]}</span>
							</li>
						{/each}
					</ul>
				{/if}
				{#if pull.tasks.open}
					<span
						class="flex items-center gap-1"
						title="{pull.tasks.open} open task{pull.tasks.open === 1 ? '' : 's'}"
					>
						<svg viewBox="0 0 16 16" class="size-4" aria-hidden="true">
							<rect
								x="2.75"
								y="2.75"
								width="10.5"
								height="10.5"
								rx="2"
								fill="none"
								stroke="currentColor"
								stroke-width="1.5"
							/>
						</svg>
						{pull.tasks.open}
						<span class="sr-only">open task{pull.tasks.open === 1 ? '' : 's'}</span>
					</span>
				{/if}
				{#if pull.comments}
					<a
						href={pullHref(owner, repo, pull.number)}
						class="flex items-center gap-1 rounded-sm hover:text-ink"
						aria-label="{pull.comments} comment{pull.comments === 1 ? '' : 's'}"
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
						{pull.comments}
					</a>
				{/if}
			</div>
		</li>
	{/each}
</ul>
