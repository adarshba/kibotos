<script lang="ts">
	import { refreshAll } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { api, loginHref } from '#lib/api.ts';
	import Field from '#lib/components/Field.svelte';
	import Form from '#lib/components/Form.svelte';
	import Html from '#lib/components/Html.svelte';
	import IssueSidebar from '#lib/components/IssueSidebar.svelte';
	import IssueState from '#lib/components/IssueState.svelte';
	import MarkdownEditor from '#lib/components/MarkdownEditor.svelte';
	import Timeline from '#lib/components/Timeline.svelte';
	import { relativeTime } from '#lib/format.ts';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const { owner, name } = $derived(data.repo);
	const issue = $derived(data.issue);

	let retitle: { title: string } | undefined = $state();
	let rewrite: { body: string } | undefined = $state();
	let comment = $state('');

	const update = async (change: { title?: string; body?: string }) => {
		await api.updateIssue(owner, name, issue.number, change);
		retitle = undefined;
		rewrite = undefined;
		await refreshAll();
	};

	const post = async () => {
		await api.comment(owner, name, issue.number, { body: comment });
		comment = '';
		await refreshAll();
	};

	const actions = {
		edit: async (id: number, body: string) => {
			await api.editComment(owner, name, issue.number, id, { body });
			await refreshAll();
		},
		remove: async (id: number) => {
			await api.deleteComment(owner, name, issue.number, id);
			await refreshAll();
		}
	};

	const flip = async () => {
		await api.updateIssue(owner, name, issue.number, {
			state: issue.state === 'open' ? 'closed' : 'open'
		});
		await refreshAll();
	};
</script>

<svelte:head>
	<title>#{issue.number} {issue.title} – {owner}/{name} – kibotos</title>
</svelte:head>

<header class="mb-6 border-b border-line pb-4">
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
				{issue.title}
				<span class="font-normal text-muted">#{issue.number}</span>
			</h2>
			{#if issue.can.edit}
				<button
					type="button"
					class="button button-quiet py-1 text-sm"
					onclick={() => (retitle = { title: issue.title })}
				>
					Edit title
				</button>
			{/if}
		</div>
	{/if}
	<p class="mt-2 flex flex-wrap items-center gap-x-2 gap-y-1 text-sm text-muted">
		<IssueState state={issue.state} badge />
		<span>
			{#if issue.author}
				<a
					href={resolve('/[owner]', { owner: issue.author })}
					class="rounded-sm font-semibold text-ink hover:underline"
				>
					{issue.author}
				</a>
			{:else}
				A deleted user
			{/if}
			opened this <time datetime={issue.created_at}>{relativeTime(issue.created_at)}</time>
			{#if issue.state === 'closed' && issue.closed_at}
				· closed
				{#if issue.closed_by}by {issue.closed_by}{/if}
				<time datetime={issue.closed_at}>{relativeTime(issue.closed_at)}</time>
			{/if}
			· {issue.comments} comment{issue.comments === 1 ? '' : 's'}
		</span>
	</p>
</header>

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
					<span class="font-semibold text-text">{issue.author ?? 'A deleted user'}</span>
					opened <time datetime={issue.created_at}>{relativeTime(issue.created_at)}</time>
				</p>
				{#if issue.can.edit && !rewrite}
					<button
						type="button"
						class="rounded-sm text-ink hover:underline"
						onclick={() => (rewrite = { body: issue.body })}
					>
						Edit<span class="sr-only"> description</span>
					</button>
				{/if}
			</header>
			{#if rewrite}
				{@const draft = rewrite}
				<Form submit={() => update({ body: draft.body })} class="flex flex-col gap-3 p-4">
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
			{:else if issue.body.trim()}
				<Html html={issue.html} class="readme min-w-0 px-4 py-3 break-words" />
			{:else}
				<p class="px-4 py-3 text-muted italic">No description provided.</p>
			{/if}
		</article>

		<Timeline {owner} repo={name} items={data.items} {actions} />

		{#if issue.can.comment}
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
		{#if issue.can.set_state}
			<Form submit={flip} class="flex flex-col items-end gap-2">
				{#snippet children(flipping)}
					<button type="submit" class="button button-quiet" disabled={flipping}>
						{issue.state === 'open' ? 'Close issue' : 'Reopen issue'}
					</button>
				{/snippet}
			</Form>
		{/if}
	</div>

	<IssueSidebar
		{owner}
		repo={name}
		{issue}
		labels={data.labels}
		members={data.members}
		milestones={data.milestones}
	/>
</div>
