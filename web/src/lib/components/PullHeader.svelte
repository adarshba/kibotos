<script lang="ts">
	import { refreshAll } from '$app/navigation';
	import { page } from '$app/state';
	import { api, branchRev, pipelineHref, pullHref, treeHref } from '#lib/api.ts';
	import Attribution from '#lib/components/Attribution.svelte';
	import Field from '#lib/components/Field.svelte';
	import Form from '#lib/components/Form.svelte';
	import PipelineStatus from '#lib/components/PipelineStatus.svelte';
	import PullState from '#lib/components/PullState.svelte';
	import { compactCount, relativeTime } from '#lib/format.ts';
	import type { Pull } from '#lib/types';

	let {
		owner,
		repo,
		pull,
		files,
		branches
	}: { owner: string; repo: string; pull: Pull; files: number; branches?: ReadonlySet<string> } =
		$props();

	let retitle: { title: string } | undefined = $state();

	const update = async (change: { title?: string; draft?: boolean }) => {
		await api.updatePull(owner, repo, pull.number, change);
		retitle = undefined;
		await refreshAll();
	};

	const tabs = $derived([
		{
			href: pullHref(owner, repo, pull.number),
			label: 'Overview',
			current: page.route.id === '/[owner]/[repo]/pulls/[number=integer]'
		},
		{
			href: pullHref(owner, repo, pull.number, 'diff'),
			label: 'Diff',
			count: files,
			current: page.route.id === '/[owner]/[repo]/pulls/[number=integer]/diff'
		},
		{
			href: pullHref(owner, repo, pull.number, 'commits'),
			label: 'Commits',
			count: pull.ahead,
			current: page.route.id === '/[owner]/[repo]/pulls/[number=integer]/commits'
		}
	]);
</script>

{#snippet ref(branch: string)}
	{#if !branches || branches.has(branch)}
		<a
			href={treeHref(owner, repo, branchRev(branch))}
			class="rounded-sm bg-band px-1.5 font-mono break-all text-text hover:underline"
		>
			{branch}
		</a>
	{:else}
		<span class="rounded-sm bg-band px-1.5 font-mono break-all text-text">{branch}</span>
	{/if}
{/snippet}

<header class="mb-6 border-b border-line">
	{#if retitle}
		{@const draft = retitle}
		<Form submit={() => update({ title: draft.title.trim() })} class="flex flex-col gap-2">
			{#snippet children(pending)}
				<Field name="title" label="Title">
					{#snippet children(field)}
						<input
							{...field}
							bind:value={draft.title}
							required
							maxlength="255"
							class="input text-lg"
							{@attach (node: HTMLInputElement) => node.select()}
						/>
					{/snippet}
				</Field>
				<div class="flex gap-2">
					<button type="submit" class="button py-1" disabled={pending || !draft.title.trim()}>
						{pending ? 'Saving…' : 'Save'}
					</button>
					<button
						type="button"
						class="button button-quiet py-1"
						onclick={() => (retitle = undefined)}
					>
						Cancel
					</button>
				</div>
			{/snippet}
		</Form>
	{:else}
		<div class="flex flex-wrap items-start justify-between gap-3">
			<h2 class="min-w-0 text-2xl font-semibold break-words">
				{pull.title}
				<span class="font-normal text-muted">#{pull.number}</span>
			</h2>
			{#if pull.can.edit}
				<div class="flex flex-wrap gap-2">
					{#if pull.draft}
						<Form submit={() => update({ draft: false })}>
							{#snippet children(pending)}
								<button type="submit" class="button button-quiet py-1 text-sm" disabled={pending}>
									Mark ready for review
								</button>
							{/snippet}
						</Form>
					{/if}
					<button
						type="button"
						class="button button-quiet py-1 text-sm"
						onclick={() => (retitle = { title: pull.title })}
					>
						Edit title
					</button>
				</div>
			{/if}
		</div>
	{/if}
	<p class="mt-2 flex flex-wrap items-center gap-x-2 gap-y-1 text-sm text-muted">
		<PullState state={pull.state} badge />
		{#if pull.draft}
			<span class="badge">Draft</span>
		{/if}
		{#if pull.pipeline}
			<PipelineStatus
				status={pull.pipeline.status}
				href={pipelineHref(owner, repo, pull.pipeline.id)}
				label="Pipeline #{pull.pipeline.id}"
				compact
			/>
		{/if}
		<span class="min-w-0 break-words">
			{#if pull.state === 'merged'}
				{#if pull.merged_by}
					<Attribution name={pull.merged_by} /> merged
				{:else}
					Merged
				{/if}
				{pull.ahead} commit{pull.ahead === 1 ? '' : 's'} into {@render ref(pull.target)}
				from {@render ref(pull.source)}
				{#if pull.merged_at}
					<time datetime={pull.merged_at}>{relativeTime(pull.merged_at)}</time>
				{/if}
			{:else}
				<Attribution name={pull.author} external={pull.external_author} />
				{pull.state === 'open' ? 'wants' : 'wanted'} to merge {@render ref(pull.source)}
				into {@render ref(pull.target)}
				{#if pull.state === 'declined' && pull.closed_at}
					· declined <time datetime={pull.closed_at}>{relativeTime(pull.closed_at)}</time>
				{:else}
					· opened <time datetime={pull.created_at}>{relativeTime(pull.created_at)}</time>
				{/if}
			{/if}
		</span>
	</p>

	<nav aria-label="Pull request" class="mt-4 -mb-px overflow-x-auto">
		<ul class="flex gap-1 whitespace-nowrap">
			{#each tabs as tab (tab.label)}
				<li>
					<a
						href={tab.href}
						aria-current={tab.current ? 'page' : undefined}
						class="flex items-center gap-2 border-b-3 border-transparent px-3 py-2 text-muted hover:text-ink aria-[current=page]:border-accent aria-[current=page]:font-semibold aria-[current=page]:text-ink"
					>
						{tab.label}
						{#if tab.count !== undefined}
							<span class="badge">{compactCount(tab.count)}</span>
						{/if}
					</a>
				</li>
			{/each}
		</ul>
	</nav>
</header>
