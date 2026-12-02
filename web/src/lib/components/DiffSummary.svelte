<script lang="ts">
	import type { Diff } from '#lib/types';

	let { diff, empty }: { diff: Diff; empty: string } = $props();

	const plural = (count: number, noun: string) =>
		`${count.toLocaleString('en')} ${noun}${count === 1 ? '' : 's'}`;
</script>

<section aria-labelledby="files-heading">
	<h2 id="files-heading" class="mb-2 text-lg font-semibold">
		{plural(diff.changed, 'file')} changed
		<span class="font-mono text-sm font-normal">
			<span class="text-ok">+{diff.additions.toLocaleString('en')}</span>
			<span class="text-danger">−{diff.deletions.toLocaleString('en')}</span>
		</span>
	</h2>
	{#if diff.truncated}
		<p class="mb-2 text-sm text-muted" role="note">
			Showing {diff.files.length.toLocaleString('en')} of {diff.changed.toLocaleString('en')} files. Clone
			the repository to see the rest.
		</p>
	{/if}
	{#if diff.files.length}
		<ul class="divide-y divide-line rounded-md border border-line bg-surface text-sm">
			{#each diff.files as file, index (index)}
				<li class="flex items-center gap-3 px-4 py-1.5">
					<span class="badge w-20 shrink-0 text-center capitalize">{file.status}</span>
					<a
						href="#file-{encodeURIComponent(file.path)}"
						class="min-w-0 flex-1 truncate rounded-sm font-mono text-ink hover:underline"
					>
						{file.old_path ? `${file.old_path} → ` : ''}{file.path}
					</a>
					<span class="shrink-0 font-mono tabular-nums">
						<span class="text-ok">+{file.additions.toLocaleString('en')}</span>
						<span class="text-danger">−{file.deletions.toLocaleString('en')}</span>
					</span>
				</li>
			{/each}
		</ul>
	{:else}
		<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
			{empty}
		</p>
	{/if}
</section>
