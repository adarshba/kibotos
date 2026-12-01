<script lang="ts">
	import { relativeTime } from '#lib/format.ts';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const commit = $derived(data.repo.lastCommit);
</script>

<div class="grid gap-8 lg:grid-cols-[minmax(0,1fr)_18rem]">
	<article
		class="readme min-w-0 rounded-md border border-line bg-surface p-4 sm:p-6"
		aria-label="README"
	>
		<!-- eslint-disable-next-line svelte/no-at-html-tags -- readme is SafeHtml: phase 0 serves repo-authored placeholder markup -->
		{@html data.repo.readme}
	</article>

	<aside class="flex flex-col gap-6 text-sm">
		<section>
			<h2 class="mb-2 text-base font-semibold">Latest commit</h2>
			<p class="font-semibold text-text">{commit.summary}</p>
			<p class="mt-1 text-muted">
				{commit.author} committed
				<time datetime={commit.committedAt}>{relativeTime(commit.committedAt)}</time>
			</p>
			<p class="mt-1 font-mono text-muted" title={commit.id}>{commit.id.slice(0, 10)}</p>
		</section>
		<section>
			<h2 class="mb-2 text-base font-semibold">Default branch</h2>
			<p class="font-mono">{data.repo.defaultBranch}</p>
		</section>
	</aside>
</div>
