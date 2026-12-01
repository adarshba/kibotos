<script lang="ts">
	import { page } from '$app/state';
	import { rawHref } from '#lib/api.ts';
	import Html from '#lib/components/Html.svelte';
	import { byteSize } from '#lib/format.ts';
	import type { Blob } from '#lib/types';

	let { owner, repo, blob }: { owner: string; repo: string; blob: Blob } = $props();

	const raw = $derived(rawHref(owner, repo, blob.commit, blob.path));
	const name = $derived(blob.path.split('/').at(-1) ?? blob.path);
	const lines = $derived(blob.body.kind === 'text' ? blob.body.lines : 0);
</script>

<section class="overflow-hidden rounded-md border border-line bg-surface" aria-label={name}>
	<header
		class="flex flex-wrap items-center justify-between gap-2 border-b border-line bg-band px-4 py-2"
	>
		<p class="text-sm text-muted">
			{#if blob.body.kind === 'text'}
				{lines.toLocaleString('en')} line{lines === 1 ? '' : 's'} ·
			{/if}
			{byteSize(blob.size)}
		</p>
		<div class="flex gap-2">
			<a href={raw} rel="external" class="button button-quiet py-1 text-sm">
				Raw<span class="sr-only"> {name}</span>
			</a>
			<a href={raw} rel="external" download={name} class="button button-quiet py-1 text-sm">
				Download<span class="sr-only"> {name}</span>
			</a>
		</div>
	</header>

	{#if blob.body.kind === 'text'}
		{#if lines}
			<div class="flex overflow-x-auto font-mono text-sm leading-6">
				<div
					aria-hidden="true"
					class="sticky left-0 flex shrink-0 flex-col border-r border-line bg-surface py-2 text-right select-none"
				>
					{#each { length: lines }, index (index)}
						<a
							id="L{index + 1}"
							href="#L{index + 1}"
							tabindex="-1"
							class={[
								'scroll-mt-24 px-3 text-muted hover:text-ink',
								page.url.hash === `#L${index + 1}` && 'bg-accent/25 text-ink'
							]}
						>
							{index + 1}
						</a>
					{/each}
				</div>
				<pre class="min-w-0 flex-1 px-4 py-2"><Html tag="code" html={blob.body.html} /></pre>
			</div>
		{:else}
			<p class="px-4 py-10 text-center text-muted">This file is empty.</p>
		{/if}
	{:else if blob.body.kind === 'image'}
		<div class="grid place-items-center bg-canvas p-4">
			<img src={raw} alt={name} class="max-h-[70vh] max-w-full" />
		</div>
	{:else if blob.body.kind === 'binary'}
		<p class="px-4 py-10 text-center text-muted">This is a binary file. Download it to open it.</p>
	{:else}
		<p class="px-4 py-10 text-center text-muted">
			This file is {byteSize(blob.size)}, too large to show here. Open it raw or download it.
		</p>
	{/if}
</section>
