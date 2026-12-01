<script lang="ts">
	import { commitHref, commitsHref, treeHref } from '#lib/api.ts';
	import Pager from '#lib/components/Pager.svelte';
	import { relativeTime } from '#lib/format.ts';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const { owner, name } = $derived(data.repo);
</script>

<svelte:head>
	<title>Tags – {owner}/{name} – kibotos</title>
</svelte:head>

<h2 id="tags-heading" class="sr-only">Tags</h2>

{#if data.tags.length}
	<ul
		aria-labelledby="tags-heading"
		class="divide-y divide-line rounded-md border border-line bg-surface"
	>
		{#each data.tags as tag (tag.name)}
			<li class="flex flex-col gap-3 px-4 py-3 sm:flex-row sm:items-start">
				<div class="min-w-0 flex-1">
					<a
						href={treeHref(owner, name, `refs/tags/${tag.name}`)}
						class="rounded-sm font-mono font-semibold break-all text-ink hover:underline"
					>
						{tag.name}
					</a>
					{#if tag.annotation}
						{#if tag.annotation.message.trim()}
							<pre
								class="mt-1 font-sans text-sm break-words whitespace-pre-wrap">{tag.annotation.message.trim()}</pre>
						{/if}
						{#if tag.annotation.tagger}
							<p class="mt-1 text-sm text-muted">
								Tagged by {tag.annotation.tagger.name}
								<time datetime={tag.annotation.tagger.time}>
									{relativeTime(tag.annotation.tagger.time)}
								</time>
							</p>
						{/if}
					{/if}
					<p class="mt-1 text-sm break-words text-muted">
						<a
							href={commitHref(owner, name, tag.commit.sha)}
							class="rounded-sm font-mono text-ink hover:underline"
						>
							{tag.commit.short}
						</a>
						{tag.commit.subject} ·
						<time datetime={tag.commit.committer.time}>
							{relativeTime(tag.commit.committer.time)}
						</time>
					</p>
				</div>
				<a
					href={commitsHref(owner, name, `refs/tags/${tag.name}`)}
					class="button button-quiet shrink-0 self-start py-1 text-sm"
				>
					Commits<span class="sr-only"> on {tag.name}</span>
				</a>
			</li>
		{/each}
	</ul>
{:else}
	<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
		{data.page > 1 ? 'There are no more tags.' : 'There are no tags yet.'}
	</p>
{/if}
<Pager current={data.page} more={data.more} />
