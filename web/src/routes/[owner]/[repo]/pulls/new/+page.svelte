<script lang="ts">
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { api, compareHref, loginHref, pullHref } from '#lib/api.ts';
	import CommitList from '#lib/components/CommitList.svelte';
	import DiffFile from '#lib/components/DiffFile.svelte';
	import DiffSummary from '#lib/components/DiffSummary.svelte';
	import Field from '#lib/components/Field.svelte';
	import Form from '#lib/components/Form.svelte';
	import MarkdownEditor from '#lib/components/MarkdownEditor.svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const { owner, name } = $derived(data.repo);
	const compare = $derived(
		data.outcome && 'compare' in data.outcome ? data.outcome.compare : undefined
	);
	const problem = $derived(data.outcome && 'problem' in data.outcome ? data.outcome.problem : '');
	const branches = $derived(data.refs.branches.map((branch) => branch.name));
	const candidates = $derived(
		data.members.map(({ username }) => username).filter((name) => name !== data.viewer?.username)
	);

	let title = $derived(
		compare?.commits.length === 1 ? (compare.commits[0]?.subject ?? '') : data.source
	);
	let body = $state('');
	let reviewers: string[] = $state([]);
	let draft = $state(false);

	const pick = (change: { source?: string; target?: string }) =>
		goto(compareHref(owner, name, { source: data.source, target: data.target, ...change }), {
			reset: false
		});

	const open = async () => {
		const pull = await api.createPull(owner, name, {
			title: title.trim(),
			source: data.source,
			target: data.target,
			...(body.trim() && { body }),
			...(reviewers.length && { reviewers }),
			...(draft && { draft })
		});
		await goto(pullHref(owner, name, pull.number), { invalidateAll: true });
	};

	const plural = (count: number, noun: string) =>
		`${count.toLocaleString('en')} ${noun}${count === 1 ? '' : 's'}`;

	const picker =
		'flex max-h-64 flex-col gap-1 overflow-y-auto rounded-md border border-line bg-surface p-2';
</script>

<svelte:head>
	<title>New pull request – {owner}/{name} – kibotos</title>
</svelte:head>

<h2 class="mb-4 text-xl font-semibold">New pull request</h2>

{#if branches.length < 2}
	<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
		A pull request merges one branch into another. Push a second branch to open one.
	</p>
{:else}
	<div
		class="panel mb-6 grid gap-4 sm:grid-cols-[minmax(0,1fr)_auto_minmax(0,1fr)] sm:items-end"
		role="group"
		aria-label="Branches to compare"
	>
		<label class="flex min-w-0 flex-col gap-1">
			<span class="font-semibold">Source</span>
			<select
				class="input font-mono text-sm"
				value={data.source}
				onchange={(event) => pick({ source: event.currentTarget.value })}
			>
				<option value="" disabled>Choose a branch</option>
				{#each branches as branch (branch)}
					<option value={branch}>{branch}</option>
				{/each}
			</select>
		</label>
		<span class="hidden pb-2 text-center text-muted sm:block" aria-hidden="true">→</span>
		<label class="flex min-w-0 flex-col gap-1">
			<span class="font-semibold">Target</span>
			<select
				class="input font-mono text-sm"
				value={data.target}
				onchange={(event) => pick({ target: event.currentTarget.value })}
			>
				{#each branches as branch (branch)}
					<option value={branch}>{branch}</option>
				{/each}
			</select>
		</label>
	</div>

	{#if problem}
		<p class="mb-6 font-semibold text-danger" role="alert">{problem}</p>
	{:else if !compare}
		<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
			Choose the branch with your changes as the source.
		</p>
	{:else}
		<p class="mb-4 text-sm text-muted" role="status">
			<span class="font-mono break-all text-text">{compare.source}</span> is
			{plural(compare.ahead, 'commit')} ahead of and {plural(compare.behind, 'commit')} behind
			<span class="font-mono break-all text-text">{compare.target}</span>.
		</p>

		{#if compare.pull !== null}
			<p class="panel mb-6">
				An open pull request already merges these branches.
				<a
					href={pullHref(owner, name, compare.pull)}
					class="font-semibold text-ink underline underline-offset-2"
				>
					View #{compare.pull}
				</a>
			</p>
		{:else if compare.ahead === 0}
			<p class="mb-6 rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
				{compare.source} has no commits that {compare.target} lacks, so there is nothing to merge.
			</p>
		{:else if !data.viewer}
			<p class="mb-6 rounded-md border border-dashed border-line px-4 py-6 text-center text-muted">
				<a href={loginHref(page.url)} class="font-semibold text-ink underline underline-offset-2">
					Sign in to open a pull request
				</a>
			</p>
		{:else}
			<Form submit={open} class="mb-8 grid gap-6 lg:grid-cols-[minmax(0,1fr)_16rem]">
				{#snippet children(pending)}
					<div class="panel flex min-w-0 flex-col gap-4">
						<Field name="title" label="Title">
							{#snippet children(field)}
								<input {...field} bind:value={title} required maxlength="255" class="input" />
							{/snippet}
						</Field>
						<Field name="body" label="Description (optional)">
							{#snippet children(field)}
								<MarkdownEditor {field} bind:value={body} {owner} repo={name} rows={8} />
							{/snippet}
						</Field>
						<label class="flex items-center gap-2">
							<input type="checkbox" bind:checked={draft} />
							Open as a draft, which can’t be merged until it is marked ready
						</label>
						<button type="submit" class="button self-start" disabled={pending || !title.trim()}>
							{pending ? 'Opening…' : 'Open pull request'}
						</button>
					</div>
					<fieldset class="flex flex-col gap-1 text-sm">
						<legend class="mb-1 font-semibold">Reviewers</legend>
						{#if candidates.length}
							<div class={picker}>
								{#each candidates as candidate (candidate)}
									<label class="flex items-center gap-2 break-all">
										<input type="checkbox" bind:group={reviewers} value={candidate} />
										{candidate}
									</label>
								{/each}
							</div>
						{:else}
							<p class="text-muted">
								Add collaborators to this repository to ask them for a review.
							</p>
						{/if}
					</fieldset>
				{/snippet}
			</Form>
		{/if}

		{#if compare.commits.length}
			<section aria-labelledby="commits-heading" class="mb-8">
				<h2 id="commits-heading" class="mb-2 text-lg font-semibold">
					{plural(compare.ahead, 'commit')}
				</h2>
				<CommitList {owner} repo={name} commits={compare.commits} />
			</section>
		{/if}

		<div class="flex flex-col gap-6">
			<DiffSummary diff={compare.diff} empty="These branches have the same files." />
			{#each compare.diff.files as file, index (index)}
				<DiffFile {file} {index} />
			{/each}
		</div>
	{/if}
{/if}
