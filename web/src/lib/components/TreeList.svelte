<script lang="ts">
	import { treeHref } from '#lib/api.ts';
	import { byteSize } from '#lib/format.ts';
	import type { EntryKind, Tree } from '#lib/types';

	let { owner, repo, ref, tree }: { owner: string; repo: string; ref: string; tree: Tree } =
		$props();

	const icons: Record<EntryKind, { label: string; path: string }> = {
		tree: { label: 'Folder', path: 'M1.5 3.5h5l1.5 2h6.5v7.5h-13z' },
		blob: { label: 'File', path: 'M3.5 1.5h6l3 3v10h-9zM9.5 1.5v3h3' },
		symlink: { label: 'Symbolic link', path: 'M3.5 1.5h6l3 3v10h-9zM6 11l4-4M7 7h3v3' },
		submodule: { label: 'Submodule', path: 'M1.5 3.5h5l1.5 2h6.5v7.5h-13zM6 9.5h4' }
	};
</script>

{#if tree.entries.length}
	<ul class="divide-y divide-line rounded-md border border-line bg-surface">
		{#each tree.entries as entry (entry.path)}
			<li class="flex items-center gap-3 px-4 py-2">
				<svg
					viewBox="0 0 16 16"
					class={['size-4 shrink-0', entry.kind === 'tree' ? 'text-accent' : 'text-muted']}
					role="img"
					aria-label={icons[entry.kind].label}
				>
					<path
						d={icons[entry.kind].path}
						fill="none"
						stroke="currentColor"
						stroke-width="1.25"
						stroke-linejoin="round"
					/>
				</svg>
				{#if entry.kind === 'submodule'}
					<span class="min-w-0 flex-1 truncate font-mono text-sm">{entry.name}</span>
					<span class="badge">submodule</span>
				{:else}
					<a
						href={treeHref(owner, repo, ref, entry.path)}
						class="min-w-0 flex-1 truncate rounded-sm font-mono text-sm text-ink hover:underline"
					>
						{entry.name}{entry.kind === 'tree' ? '/' : ''}
					</a>
					{#if entry.size !== null}
						<span class="shrink-0 text-sm text-muted">{byteSize(entry.size)}</span>
					{/if}
				{/if}
			</li>
		{/each}
	</ul>
	{#if tree.truncated}
		<p class="mt-2 text-sm text-muted" role="note">
			Showing the first {tree.entries.length.toLocaleString('en')} entries. Clone the repository to see
			the rest.
		</p>
	{/if}
{:else}
	<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
		This folder is empty.
	</p>
{/if}
