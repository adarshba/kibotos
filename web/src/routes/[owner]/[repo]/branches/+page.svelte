<script lang="ts">
	import { refreshAll } from '$app/navigation';
	import { api, branchRev, commitHref, commitsHref, pipelineHref, treeHref } from '#lib/api.ts';
	import Divergence from '#lib/components/Divergence.svelte';
	import Form from '#lib/components/Form.svelte';
	import Pager from '#lib/components/Pager.svelte';
	import PipelineStatus from '#lib/components/PipelineStatus.svelte';
	import { RESTRICTIONS } from '#lib/constants.ts';
	import { relativeTime } from '#lib/format.ts';
	import type { RestrictionKind } from '#lib/types';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const { owner, name } = $derived(data.repo);

	let deleting: string | undefined = $state();
	let cancelled: string | undefined = $state();

	const remove = async (branch: string) => {
		await api.deleteBranch(owner, name, branch);
		deleting = undefined;
		await refreshAll();
	};

	const restrictions = (kinds: RestrictionKind[]) =>
		RESTRICTIONS.filter(({ kind }) => kinds.includes(kind))
			.map(({ label }) => label)
			.join(', ');

	const scale = $derived(
		Math.max(
			0,
			...data.branches.map(({ divergence }) =>
				divergence ? Math.max(divergence.ahead, divergence.behind) : 0
			)
		)
	);
</script>

<svelte:head>
	<title>Branches – {owner}/{name} – kibotos</title>
</svelte:head>

<h2 id="branches-heading" class="sr-only">Branches</h2>

{#if data.branches.length}
	<ul
		aria-labelledby="branches-heading"
		class="divide-y divide-line rounded-md border border-line bg-surface"
	>
		{#each data.branches as branch (branch.name)}
			<li class="flex flex-col gap-3 px-4 py-3 sm:flex-row sm:items-center">
				<div class="min-w-0 flex-1">
					<p class="flex flex-wrap items-center gap-2">
						<a
							href={treeHref(owner, name, branchRev(branch.name))}
							class="rounded-sm font-mono font-semibold break-all text-ink hover:underline"
						>
							{branch.name}
						</a>
						{#if branch.default}
							<span class="badge">Default</span>
						{/if}
						{#if branch.pipeline}
							<PipelineStatus
								status={branch.pipeline.status}
								href={pipelineHref(owner, name, branch.pipeline.id)}
								label="Pipeline #{branch.pipeline.id}"
								compact
							/>
						{/if}
						{#if branch.restrictions.length}
							{@const rules = restrictions(branch.restrictions)}
							<span class="inline-flex items-center text-warn" title={rules}>
								<svg viewBox="0 0 16 16" class="size-4" aria-hidden="true">
									<rect x="3" y="7" width="10" height="7" rx="1.5" fill="currentColor" />
									<path
										d="M5.5 7V5a2.5 2.5 0 0 1 5 0v2"
										fill="none"
										stroke="currentColor"
										stroke-width="1.5"
									/>
								</svg>
								<span class="sr-only">Protected: {rules}</span>
							</span>
						{/if}
					</p>
					<p class="mt-0.5 text-sm break-words text-muted">
						<a
							href={commitHref(owner, name, branch.commit.sha)}
							class="rounded-sm font-mono text-ink hover:underline"
						>
							{branch.commit.short}
						</a>
						{branch.commit.subject} ·
						{branch.commit.author.name} ·
						<time datetime={branch.commit.committer.time}>
							{relativeTime(branch.commit.committer.time)}
						</time>
					</p>
				</div>
				{#if branch.divergence}
					<Divergence divergence={branch.divergence} {scale} />
				{/if}
				<a
					href={commitsHref(owner, name, branchRev(branch.name))}
					class="button button-quiet shrink-0 self-start py-1 text-sm sm:self-center"
				>
					Commits<span class="sr-only"> on {branch.name}</span>
				</a>
				{#if branch.can_delete}
					<Form
						submit={() => remove(branch.name)}
						class="flex shrink-0 flex-col items-start gap-2 self-start sm:self-center"
					>
						{#snippet children(pending)}
							{#if deleting === branch.name}
								<div class="flex flex-wrap gap-2">
									<button
										type="submit"
										class="button button-danger py-1 text-sm"
										disabled={pending}
										{@attach (node: HTMLElement) => node.focus()}
									>
										Delete {branch.name}
									</button>
									<button
										type="button"
										class="button button-quiet py-1 text-sm"
										onclick={() => ([cancelled, deleting] = [deleting, undefined])}
									>
										Cancel
									</button>
								</div>
							{:else}
								<button
									type="button"
									class="button button-quiet py-1 text-sm"
									{@attach (node: HTMLElement) => {
										if (cancelled !== branch.name) return;
										cancelled = undefined;
										node.focus();
									}}
									onclick={() => (deleting = branch.name)}
								>
									Delete<span class="sr-only"> {branch.name}</span>
								</button>
							{/if}
						{/snippet}
					</Form>
				{/if}
			</li>
		{/each}
	</ul>
{:else}
	<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
		{data.page > 1 ? 'There are no more branches.' : 'There are no branches yet.'}
	</p>
{/if}
<Pager current={data.page} more={data.more} />
