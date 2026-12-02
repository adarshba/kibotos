<script lang="ts">
	import { refreshAll } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { api, issueHref } from '#lib/api.ts';
	import Field from '#lib/components/Field.svelte';
	import Form from '#lib/components/Form.svelte';
	import Html from '#lib/components/Html.svelte';
	import LabelChip from '#lib/components/LabelChip.svelte';
	import MarkdownEditor from '#lib/components/MarkdownEditor.svelte';
	import { relativeTime } from '#lib/format.ts';
	import type { TimelineItem } from '#lib/types';

	let {
		owner,
		repo,
		number,
		items
	}: { owner: string; repo: string; number: number; items: TimelineItem[] } = $props();

	let editing: { id: number; body: string } | undefined = $state();
	let deleting: number | undefined = $state();

	const save = async (id: number, body: string) => {
		await api.editComment(owner, repo, number, id, { body });
		editing = undefined;
		await refreshAll();
	};

	const remove = async (id: number) => {
		await api.deleteComment(owner, repo, number, id);
		deleting = undefined;
		await refreshAll();
	};
</script>

{#snippet person(name: string | null)}
	{#if name}
		<a
			href={resolve('/[owner]', { owner: name })}
			class="rounded-sm font-semibold text-ink hover:underline"
		>
			{name}
		</a>
	{:else}
		<span class="font-semibold">A deleted user</span>
	{/if}
{/snippet}

<ol class="flex flex-col gap-4" aria-label="Activity">
	{#each items as item (`${item.kind}-${item.id}`)}
		{#if item.kind === 'comment'}
			<li id="comment-{item.id}" class="overflow-hidden rounded-md border border-line bg-surface">
				<header
					class="flex flex-wrap items-center justify-between gap-2 border-b border-line bg-band px-4 py-2 text-sm"
				>
					<p class="min-w-0 break-words text-muted">
						{@render person(item.author)}
						commented
						<a href="#comment-{item.id}" class="rounded-sm hover:underline">
							<time datetime={item.created_at}>{relativeTime(item.created_at)}</time>
						</a>
						{#if item.edited_at}
							· <span title="Edited {relativeTime(item.edited_at)}">edited</span>
						{/if}
					</p>
					{#if (item.can_edit || item.can_delete) && editing?.id !== item.id && deleting !== item.id}
						<div class="flex gap-2">
							{#if item.can_edit}
								<button
									type="button"
									class="rounded-sm text-ink hover:underline"
									onclick={() => {
										deleting = undefined;
										editing = { id: item.id, body: item.body };
									}}
								>
									Edit<span class="sr-only"> comment</span>
								</button>
							{/if}
							{#if item.can_delete}
								<button
									type="button"
									class="rounded-sm text-danger hover:underline"
									onclick={() => (deleting = item.id)}
								>
									Delete<span class="sr-only"> comment</span>
								</button>
							{/if}
						</div>
					{/if}
				</header>
				{#if editing?.id === item.id}
					{@const draft = editing}
					<Form submit={() => save(item.id, draft.body)} class="flex flex-col gap-3 p-4">
						{#snippet children(pending)}
							<Field name="body" label="Edit comment">
								{#snippet children(field)}
									<MarkdownEditor {field} bind:value={draft.body} {owner} {repo} required />
								{/snippet}
							</Field>
							<div class="flex gap-2">
								<button type="submit" class="button py-1" disabled={pending || !draft.body.trim()}>
									{pending ? 'Saving…' : 'Save'}
								</button>
								<button
									type="button"
									class="button button-quiet py-1"
									onclick={() => (editing = undefined)}
								>
									Cancel
								</button>
							</div>
						{/snippet}
					</Form>
				{:else}
					<Html html={item.html} class="readme min-w-0 px-4 py-3 break-words" />
				{/if}
				{#if deleting === item.id}
					<Form
						submit={() => remove(item.id)}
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
			</li>
		{:else}
			{@const event = item.event}
			<li
				class="flex flex-wrap items-center gap-x-1.5 gap-y-1 px-4 text-sm wrap-anywhere text-muted"
			>
				<span class="mr-1 size-2 shrink-0 rounded-full bg-line" aria-hidden="true"></span>
				{@render person(item.actor)}
				{#if event.kind === 'closed'}
					closed this
				{:else if event.kind === 'reopened'}
					reopened this
				{:else if event.kind === 'labelled'}
					added <LabelChip label={event} /> label
				{:else if event.kind === 'unlabelled'}
					removed <LabelChip label={event} /> label
				{:else if event.kind === 'assigned'}
					assigned {@render person(event.user)}
				{:else if event.kind === 'unassigned'}
					unassigned {@render person(event.user)}
				{:else if event.kind === 'milestoned'}
					{#if event.from && event.to}
						moved this from milestone <strong class="text-text">{event.from}</strong> to
						<strong class="text-text">{event.to}</strong>
					{:else if event.to}
						added this to milestone <strong class="text-text">{event.to}</strong>
					{:else}
						removed this from milestone <strong class="text-text">{event.from}</strong>
					{/if}
				{:else if event.kind === 'title_changed'}
					changed the title from <del class="text-text">{event.from}</del> to
					<strong class="text-text">{event.to}</strong>
				{:else if event.kind === 'referenced'}
					referenced from
					<a
						href={issueHref(owner, repo, event.source)}
						class="rounded-sm font-semibold text-ink hover:underline"
					>
						#{event.source}
					</a>
				{/if}
				<time datetime={item.created_at}>{relativeTime(item.created_at)}</time>
			</li>
		{/if}
	{/each}
</ol>
