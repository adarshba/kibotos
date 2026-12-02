<script lang="ts">
	import { refreshAll } from '$app/navigation';
	import { page } from '$app/state';
	import { api, loginHref, pullNoteActions } from '#lib/api.ts';
	import CommentThread from '#lib/components/CommentThread.svelte';
	import DiffFile from '#lib/components/DiffFile.svelte';
	import DiffSummary from '#lib/components/DiffSummary.svelte';
	import Field from '#lib/components/Field.svelte';
	import Form from '#lib/components/Form.svelte';
	import MarkdownEditor from '#lib/components/MarkdownEditor.svelte';
	import type { Line, PullComment } from '#lib/types';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const { owner, name } = $derived(data.repo);
	const pull = $derived(data.pull);
	const diff = $derived(data.diff);
	const actions = $derived(pullNoteActions(owner, name, pull.number));

	let composing: (Line & { path: string; body: string }) | undefined = $state();

	const threadsOf = (path: string) => data.threads.filter((thread) => thread.anchor?.path === path);

	const elsewhere = $derived(
		data.threads.filter((thread) => !diff.files.some((file) => file.path === thread.anchor?.path))
	);

	const post = async (draft: Line & { path: string; body: string }) => {
		await api.pullComment(owner, name, pull.number, {
			body: draft.body,
			anchor: { path: draft.path, side: draft.side, line: draft.line }
		});
		composing = undefined;
		await refreshAll();
	};
</script>

<svelte:head>
	<title>Diff · #{pull.number} {pull.title} – {owner}/{name} – kibotos</title>
</svelte:head>

{#snippet thread(note: PullComment)}
	<CommentThread {owner} repo={name} {note} {actions} commentable={pull.can.comment} />
{/snippet}

<div class="flex flex-col gap-6">
	<DiffSummary {diff} empty="This pull request changes no files." />

	{#if pull.can.comment}
		<p class="text-sm text-muted">Select a line number to comment on that line.</p>
	{:else if !data.viewer}
		<p class="text-sm text-muted">
			<a href={loginHref(page.url)} class="font-semibold text-ink underline underline-offset-2">
				Sign in
			</a>
			to comment on lines.
		</p>
	{/if}

	{#each diff.files as file, index (index)}
		<DiffFile
			{file}
			{index}
			threads={threadsOf(file.path)}
			composing={composing?.path === file.path ? composing : undefined}
			oncomment={pull.can.comment
				? (line: Line) => (composing = { ...line, path: file.path, body: '' })
				: undefined}
		>
			{#snippet notes(threads: PullComment[], line: Line | undefined)}
				{#each threads as note (note.id)}
					{@render thread(note)}
				{/each}
				{#if line && composing}
					{@const draft = composing}
					<Form
						submit={() => post(draft)}
						class="panel flex flex-col gap-3"
						{@attach (node: HTMLFormElement) => node.querySelector('textarea')?.focus()}
					>
						{#snippet children(pending)}
							<Field name="body" label="Comment on {draft.path}:{line.line}">
								{#snippet children(field)}
									<MarkdownEditor {field} bind:value={draft.body} {owner} repo={name} required />
								{/snippet}
							</Field>
							<div class="flex gap-2">
								<button type="submit" class="button py-1" disabled={pending || !draft.body.trim()}>
									{pending ? 'Commenting…' : 'Comment'}
								</button>
								<button
									type="button"
									class="button button-quiet py-1"
									onclick={() => (composing = undefined)}
								>
									Cancel
								</button>
							</div>
						{/snippet}
					</Form>
				{/if}
			{/snippet}
		</DiffFile>
	{/each}

	{#if elsewhere.length}
		<section aria-labelledby="elsewhere-heading" class="flex flex-col gap-3">
			<h2 id="elsewhere-heading" class="text-lg font-semibold">
				Comments on files no longer in this diff
			</h2>
			{#each elsewhere as note (note.id)}
				{@render thread(note)}
			{/each}
		</section>
	{/if}
</div>
