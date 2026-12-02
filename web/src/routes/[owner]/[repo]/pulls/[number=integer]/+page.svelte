<script lang="ts">
	import { refreshAll } from '$app/navigation';
	import { page } from '$app/state';
	import { api, commitHref, loginHref, pullHref, pullNoteActions } from '#lib/api.ts';
	import Attribution from '#lib/components/Attribution.svelte';
	import Field from '#lib/components/Field.svelte';
	import Form from '#lib/components/Form.svelte';
	import Html from '#lib/components/Html.svelte';
	import MarkdownEditor from '#lib/components/MarkdownEditor.svelte';
	import MergePanel from '#lib/components/MergePanel.svelte';
	import Reviewers from '#lib/components/Reviewers.svelte';
	import Timeline from '#lib/components/Timeline.svelte';
	import { STRATEGIES } from '#lib/constants.ts';
	import { relativeTime } from '#lib/format.ts';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const { owner, name } = $derived(data.repo);
	const pull = $derived(data.pull);
	const actions = $derived(pullNoteActions(owner, name, pull.number));

	let rewrite: { body: string } | undefined = $state();
	let comment = $state('');
	let note: string | null = $state(null);

	const describe = async (body: string) => {
		await api.updatePull(owner, name, pull.number, { body });
		rewrite = undefined;
		await refreshAll();
	};

	const post = async () => {
		await api.pullComment(owner, name, pull.number, { body: comment });
		comment = '';
		await refreshAll();
	};

	const flip = async () => {
		await (pull.state === 'open'
			? api.decline(owner, name, pull.number)
			: api.reopen(owner, name, pull.number));
		await refreshAll();
	};

	const strategy = $derived(STRATEGIES.find((option) => option.strategy === pull.strategy));
</script>

<div class="grid gap-8 lg:grid-cols-[minmax(0,1fr)_16rem]">
	<div class="flex min-w-0 flex-col gap-6">
		<article
			class="overflow-hidden rounded-md border border-line bg-surface"
			aria-label="Description"
		>
			<header
				class="flex flex-wrap items-center justify-between gap-2 border-b border-line bg-band px-4 py-2 text-sm"
			>
				<p class="text-muted">
					<Attribution
						name={pull.author}
						external={pull.external_author}
						plain
						class="font-semibold text-text"
					/>
					opened <time datetime={pull.created_at}>{relativeTime(pull.created_at)}</time>
				</p>
				{#if pull.can.edit && !rewrite}
					<button
						type="button"
						class="rounded-sm text-ink hover:underline"
						onclick={() => (rewrite = { body: pull.body })}
					>
						Edit<span class="sr-only"> description</span>
					</button>
				{/if}
			</header>
			{#if rewrite}
				{@const draft = rewrite}
				<Form submit={() => describe(draft.body)} class="flex flex-col gap-3 p-4">
					{#snippet children(pending)}
						<Field name="body" label="Edit description">
							{#snippet children(field)}
								<MarkdownEditor {field} bind:value={draft.body} {owner} repo={name} rows={10} />
							{/snippet}
						</Field>
						<div class="flex gap-2">
							<button type="submit" class="button py-1" disabled={pending}>
								{pending ? 'Saving…' : 'Save'}
							</button>
							<button
								type="button"
								class="button button-quiet py-1"
								onclick={() => (rewrite = undefined)}
							>
								Cancel
							</button>
						</div>
					{/snippet}
				</Form>
			{:else if pull.body.trim()}
				<Html html={pull.html} class="readme min-w-0 px-4 py-3 break-words" />
			{:else}
				<p class="px-4 py-3 text-muted italic">No description provided.</p>
			{/if}
		</article>

		{#if pull.state === 'open'}
			<MergePanel {owner} repo={name} {pull} onmerged={(kept: string | null) => (note = kept)} />
		{:else if pull.state === 'merged'}
			<p class="panel border-code-type text-sm" role="status">
				<strong class="text-code-type">Merged</strong>
				{#if pull.merged_by}by <span class="font-semibold">{pull.merged_by}</span>{/if}
				into <span class="font-mono break-all">{pull.target}</span>
				{#if strategy}with {strategy.label.toLowerCase()}{/if}
				{#if pull.merge_sha}
					<a
						href={commitHref(owner, name, pull.merge_sha)}
						class="rounded-sm font-mono text-ink hover:underline"
					>
						{pull.merge_sha.slice(0, 7)}
					</a>
				{/if}
				{#if pull.merged_at}
					<time datetime={pull.merged_at}>{relativeTime(pull.merged_at)}</time>
				{/if}
				{#if note}
					<span class="mt-1 block text-muted">{note}</span>
				{/if}
			</p>
		{:else}
			<p class="panel border-danger text-sm" role="status">
				<strong class="text-danger">Declined</strong>
				{#if pull.closed_at}
					<time datetime={pull.closed_at}>{relativeTime(pull.closed_at)}</time>
				{/if}
			</p>
		{/if}

		<Timeline
			{owner}
			repo={name}
			items={data.items}
			{actions}
			commentable={pull.can.comment}
			diffHref={pullHref(owner, name, pull.number, 'diff')}
		/>

		{#if pull.can.comment}
			<Form submit={post} class="panel flex flex-col gap-3">
				{#snippet children(pending)}
					<Field name="body" label="Add a comment">
						{#snippet children(field)}
							<MarkdownEditor {field} bind:value={comment} {owner} repo={name} required />
						{/snippet}
					</Field>
					<button type="submit" class="button self-end" disabled={pending || !comment.trim()}>
						{pending ? 'Commenting…' : 'Comment'}
					</button>
				{/snippet}
			</Form>
		{:else if !data.viewer}
			<p class="rounded-md border border-dashed border-line px-4 py-6 text-center text-muted">
				<a href={loginHref(page.url)} class="font-semibold text-ink underline underline-offset-2">
					Sign in to comment
				</a>
			</p>
		{/if}
		{#if pull.can.set_state && pull.state !== 'merged'}
			<Form submit={flip} class="flex flex-col items-end gap-2">
				{#snippet children(pending)}
					<button type="submit" class="button button-quiet" disabled={pending}>
						{pull.state === 'open' ? 'Decline pull request' : 'Reopen pull request'}
					</button>
				{/snippet}
			</Form>
		{/if}
	</div>

	<aside class="flex flex-col gap-6" aria-label="Pull request details">
		<Reviewers {owner} repo={name} {pull} members={data.members} viewer={data.viewer?.username} />
		<section aria-labelledby="tasks-heading" class="text-sm">
			<h2 id="tasks-heading" class="mb-2 font-sans text-sm font-semibold text-muted">Tasks</h2>
			<p>
				{pull.tasks.open} open · {pull.tasks.resolved} resolved
			</p>
		</section>
	</aside>
</div>
