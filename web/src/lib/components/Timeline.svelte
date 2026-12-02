<script lang="ts">
	import { resolve } from '$app/paths';
	import type { ResolvedPathname } from '$app/types';
	import { commitHref, issueHref } from '#lib/api.ts';
	import CommentThread from '#lib/components/CommentThread.svelte';
	import LabelChip from '#lib/components/LabelChip.svelte';
	import { STRATEGIES } from '#lib/constants.ts';
	import { relativeTime } from '#lib/format.ts';
	import type { EventItem, Note, NoteActions, Strategy } from '#lib/types';

	let {
		owner,
		repo,
		items,
		actions,
		commentable = false,
		diffHref
	}: {
		owner: string;
		repo: string;
		items: ((Note & { kind: 'comment' }) | (EventItem & { kind: 'event' }))[];
		actions: NoteActions;
		commentable?: boolean;
		diffHref?: ResolvedPathname;
	} = $props();

	const strategy = (chosen: Strategy) =>
		STRATEGIES.find((option) => option.strategy === chosen)?.label.toLowerCase() ?? chosen;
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
			<li>
				<CommentThread {owner} {repo} note={item} {actions} {commentable} {diffHref} />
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
				{:else if event.kind === 'updated'}
					{event.forced ? 'force-pushed' : 'pushed'}
					{event.added} commit{event.added === 1 ? '' : 's'}, updating the source from
					<a
						href={commitHref(owner, repo, event.from)}
						class="rounded-sm font-mono hover:underline"
					>
						{event.from.slice(0, 7)}
					</a>
					to
					<a href={commitHref(owner, repo, event.to)} class="rounded-sm font-mono hover:underline">
						{event.to.slice(0, 7)}
					</a>
				{:else if event.kind === 'reviewer_added'}
					added {@render person(event.user)} as a reviewer
				{:else if event.kind === 'reviewer_removed'}
					removed {@render person(event.user)} as a reviewer
				{:else if event.kind === 'approved'}
					<strong class="text-ok">approved</strong> this
				{:else if event.kind === 'unapproved'}
					withdrew their review
				{:else if event.kind === 'needs_work'}
					marked this <strong class="text-accent">needs work</strong>
				{:else if event.kind === 'merged'}
					merged this with {strategy(event.strategy)}
					<a href={commitHref(owner, repo, event.sha)} class="rounded-sm font-mono hover:underline">
						{event.sha.slice(0, 7)}
					</a>
				{:else if event.kind === 'declined'}
					declined this
				{:else if event.kind === 'retargeted'}
					changed the target from <span class="font-mono text-text">{event.from}</span> to
					<span class="font-mono text-text">{event.to}</span>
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
