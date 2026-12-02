<script lang="ts">
	import type { ResolvedPathname } from '$app/types';
	import { ApiError } from '#lib/api.ts';
	import Attribution from '#lib/components/Attribution.svelte';
	import Field from '#lib/components/Field.svelte';
	import Form from '#lib/components/Form.svelte';
	import Html from '#lib/components/Html.svelte';
	import MarkdownEditor from '#lib/components/MarkdownEditor.svelte';
	import { relativeTime } from '#lib/format.ts';
	import type { Note, NoteActions, Task } from '#lib/types';

	let {
		owner,
		repo,
		note,
		actions,
		commentable = false,
		diffHref
	}: {
		owner: string;
		repo: string;
		note: Note;
		actions: NoteActions;
		commentable?: boolean;
		diffHref?: ResolvedPathname;
	} = $props();

	type Draft = { kind: 'edit' | 'reply' | 'task'; id: number; body: string };

	let draft: Draft | undefined = $state();
	let deleting: number | undefined = $state();
	let busy = $state(false);
	let failure = $state('');

	const anchor = $derived(note.anchor);

	const open = (kind: Draft['kind'], id: number, body = '') => {
		deleting = undefined;
		draft = { kind, id, body };
	};

	const submit = async ({ kind, id, body }: Draft) => {
		if (kind === 'edit') await actions.edit(id, body);
		else if (kind === 'reply') await actions.reply?.(id, body);
		else await actions.addTask?.(id, body);
		draft = undefined;
	};

	const remove = async (id: number) => {
		await actions.remove(id);
		deleting = undefined;
	};

	const act = async (run: () => Promise<unknown>) => {
		busy = true;
		failure = '';
		try {
			await run();
		} catch (caught) {
			failure = caught instanceof ApiError ? caught.message : 'Saving failed. Try again.';
			if (!(caught instanceof ApiError)) throw caught;
		} finally {
			busy = false;
		}
	};

	const resolveTask = (id: number, box: HTMLInputElement) => {
		const resolved = box.checked;
		return act(async () => {
			try {
				await actions.setTask?.(id, { state: resolved ? 'resolved' : 'open' });
			} catch (caught) {
				box.checked = !resolved;
				throw caught;
			}
		});
	};

	const fieldLabels = { edit: 'Edit comment', reply: 'Reply', task: 'New task' } as const;
	const submitLabels = { edit: 'Save', reply: 'Reply', task: 'Add task' } as const;
	const link = 'rounded-sm text-ink hover:underline';
</script>

{#snippet editor(current: Draft)}
	<Form submit={() => submit(current)} class="flex flex-col gap-3 px-4 py-3">
		{#snippet children(pending)}
			{#if current.kind === 'task'}
				<Field name="body" label={fieldLabels.task}>
					{#snippet children(field)}
						<input
							{...field}
							bind:value={current.body}
							required
							maxlength="1000"
							class="input"
							{@attach (node: HTMLInputElement) => node.focus()}
						/>
					{/snippet}
				</Field>
			{:else}
				<Field name="body" label={fieldLabels[current.kind]}>
					{#snippet children(field)}
						<MarkdownEditor {field} bind:value={current.body} {owner} {repo} required />
					{/snippet}
				</Field>
			{/if}
			<div class="flex gap-2">
				<button type="submit" class="button py-1" disabled={pending || !current.body.trim()}>
					{pending ? 'Saving…' : submitLabels[current.kind]}
				</button>
				<button type="button" class="button button-quiet py-1" onclick={() => (draft = undefined)}>
					Cancel
				</button>
			</div>
		{/snippet}
	</Form>
{/snippet}

{#snippet task(item: Task)}
	<li class="flex items-start gap-2 py-1">
		<input
			type="checkbox"
			id="task-{item.id}"
			class="mt-1"
			checked={item.state === 'resolved'}
			disabled={!item.can_resolve || !actions.setTask || busy}
			onchange={(event) => resolveTask(item.id, event.currentTarget)}
		/>
		<label
			for="task-{item.id}"
			class={['min-w-0 flex-1 break-words', item.state === 'resolved' && 'text-muted line-through']}
		>
			{item.body}
		</label>
		<span class="shrink-0 text-xs text-muted">
			by
			<Attribution
				name={item.author}
				external={item.external_author}
				deleted="a deleted user"
				class="text-ink"
			/>
		</span>
		{#if item.state === 'resolved' && item.resolved_by}
			<span class="shrink-0 text-xs text-muted">resolved by {item.resolved_by}</span>
		{/if}
		{#if item.can_delete && actions.removeTask}
			{@const removeTask = actions.removeTask}
			<button
				type="button"
				class="shrink-0 rounded-sm text-xs text-danger hover:underline"
				disabled={busy}
				onclick={() => act(() => removeTask(item.id))}
			>
				Delete<span class="sr-only"> task {item.body}</span>
			</button>
		{/if}
	</li>
{/snippet}

{#snippet card(current: Note, top: boolean)}
	<div id="comment-{current.id}" class={['scroll-mt-4', !top && 'border-t border-line']}>
		<header
			class={[
				'flex flex-wrap items-center justify-between gap-2 px-4 py-2 text-sm',
				top && 'border-b border-line bg-band'
			]}
		>
			<p class="min-w-0 break-words text-muted">
				<Attribution name={current.author} external={current.external_author} />
				{top ? 'commented' : 'replied'}
				<a href="#comment-{current.id}" class="rounded-sm hover:underline">
					<time datetime={current.created_at}>{relativeTime(current.created_at)}</time>
				</a>
				{#if current.edited_at}
					· <span title="Edited {relativeTime(current.edited_at)}">edited</span>
				{/if}
			</p>
			{#if (current.can_edit || current.can_delete) && draft?.id !== current.id && deleting !== current.id}
				<div class="flex gap-2">
					{#if current.can_edit}
						<button
							type="button"
							class={link}
							onclick={() => open('edit', current.id, current.body)}
						>
							Edit<span class="sr-only"> comment</span>
						</button>
					{/if}
					{#if current.can_delete}
						<button
							type="button"
							class="rounded-sm text-danger hover:underline"
							onclick={() => {
								draft = undefined;
								deleting = current.id;
							}}
						>
							Delete<span class="sr-only"> comment</span>
						</button>
					{/if}
				</div>
			{/if}
		</header>
		{#if draft?.kind === 'edit' && draft.id === current.id}
			{@render editor(draft)}
		{:else}
			<Html html={current.html} class="readme min-w-0 px-4 py-3 break-words" />
		{/if}
		{#if deleting === current.id}
			<Form
				submit={() => remove(current.id)}
				class="flex flex-wrap items-center gap-3 border-t border-line px-4 py-3"
			>
				{#snippet children(pending)}
					<p class="text-sm">Delete this comment? It can’t be undone.</p>
					<button
						type="submit"
						class="button button-danger py-1"
						disabled={pending}
						{@attach (node: HTMLElement) => node.focus()}
					>
						Delete comment
					</button>
					<button
						type="button"
						class="button button-quiet py-1"
						onclick={() => (deleting = undefined)}
					>
						Cancel
					</button>
				{/snippet}
			</Form>
		{/if}
		{#if current.tasks?.length}
			<ul class="mx-4 mb-3 rounded-md border border-line px-3 py-1 text-sm" aria-label="Tasks">
				{#each current.tasks as item (item.id)}
					{@render task(item)}
				{/each}
			</ul>
		{/if}
		{#if draft?.kind === 'task' && draft.id === current.id}
			{@render editor(draft)}
		{/if}
	</div>
{/snippet}

<article class="overflow-hidden rounded-md border border-line bg-surface" aria-busy={busy}>
	{#if anchor}
		<header class="border-b border-line bg-canvas text-sm">
			<p class="flex flex-wrap items-center gap-2 px-4 py-2">
				{#if diffHref}
					<a
						href="{diffHref}#file-{encodeURIComponent(anchor.path)}"
						class="min-w-0 font-mono break-all {link}"
					>
						{anchor.path}:{anchor.line}
					</a>
				{:else}
					<span class="min-w-0 font-mono break-all">{anchor.path}:{anchor.line}</span>
				{/if}
				{#if anchor.position === null}
					<span class="badge border-warn text-warn">Outdated</span>
				{/if}
			</p>
			{#if anchor.excerpt.length}
				<pre
					class="overflow-x-auto border-t border-line px-4 py-1 font-mono text-xs leading-5">{#each anchor.excerpt as line, index (index)}<Html
							tag="code"
							html={line}
							class="block"
						/>{/each}</pre>
			{/if}
		</header>
	{/if}

	{@render card(note, true)}

	{#each note.replies ?? [] as reply (reply.id)}
		{@render card(reply, false)}
	{/each}

	{#if failure}
		<p class="px-4 pb-2 text-sm font-semibold text-danger" role="alert">{failure}</p>
	{/if}

	{#if draft?.kind === 'reply' && draft.id === note.id}
		<div class="border-t border-line">{@render editor(draft)}</div>
	{:else if commentable && (actions.reply || actions.addTask)}
		<div class="flex flex-wrap gap-3 border-t border-line px-4 py-2 text-sm">
			{#if actions.reply}
				<button type="button" class={link} onclick={() => open('reply', note.id)}>
					Reply<span class="sr-only">
						to {note.author ?? note.external_author ?? 'this comment'}
					</span>
				</button>
			{/if}
			{#if actions.addTask}
				<button type="button" class={link} onclick={() => open('task', note.id)}>
					Add task<span class="sr-only"> to this comment</span>
				</button>
			{/if}
		</div>
	{/if}
</article>
