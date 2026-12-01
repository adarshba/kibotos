<script lang="ts">
	import Html from '#lib/components/Html.svelte';
	import type { FileDiff } from '#lib/types';

	let { file, index }: { file: FileDiff; index: number } = $props();

	const lines = $derived(
		file.patch.kind === 'text'
			? file.patch.hunks.reduce((sum, hunk) => sum + hunk.lines.length, 0)
			: 0
	);

	let open = $derived(lines <= 400);

	const markers = { context: ' ', added: '+', removed: '−' } as const;

	const placeholders = {
		binary: 'Binary file not shown.',
		large: 'This file is too large to show.',
		omitted: 'This diff is too long to show the rest. Clone the repository to see it.'
	} as const;

	const unchanged = {
		added: 'Added an empty file.',
		deleted: 'Deleted an empty file.',
		modified: 'Only the file mode changed.',
		renamed: 'Renamed without changes.'
	} as const;
</script>

<section
	id="file-{file.path}"
	class="scroll-mt-4 overflow-hidden rounded-md border border-line bg-surface"
	aria-labelledby="diff-{index}-name"
>
	<header
		class="flex flex-wrap items-center gap-x-3 gap-y-1 border-b border-line bg-band px-3 py-2"
	>
		<button
			type="button"
			class="grid size-7 shrink-0 place-items-center rounded-sm text-muted hover:bg-surface hover:text-ink"
			aria-expanded={open}
			aria-controls="diff-{index}-body"
			onclick={() => (open = !open)}
		>
			<svg viewBox="0 0 16 16" class={['size-3.5', !open && '-rotate-90']} aria-hidden="true">
				<path d="m3 6 5 5 5-5" fill="none" stroke="currentColor" stroke-width="2" />
			</svg>
			<span class="sr-only">Changes to {file.path}</span>
		</button>
		<span class="badge capitalize">{file.status}</span>
		<h3 id="diff-{index}-name" class="min-w-0 flex-1 font-mono text-sm font-semibold break-all">
			{#if file.old_path}
				{file.old_path} <span class="text-muted">→</span>
			{/if}
			{file.path}
		</h3>
		<p class="shrink-0 font-mono text-sm tabular-nums">
			<span class="text-ok">+{file.additions.toLocaleString('en')}</span>
			<span class="text-danger">−{file.deletions.toLocaleString('en')}</span>
		</p>
	</header>

	<div id="diff-{index}-body" hidden={!open}>
		{#if file.patch.kind === 'text'}
			{#if file.patch.hunks.length}
				<div class="overflow-x-auto">
					<table class="w-full border-collapse font-mono text-sm leading-6">
						{#each file.patch.hunks as hunk (hunk.old_start + ':' + hunk.new_start)}
							<tbody>
								<tr class="bg-band/60 text-muted">
									<td colspan="3" class="px-3 whitespace-pre">
										{hunk.header}
									</td>
								</tr>
								{#each hunk.lines as line, number (number)}
									<tr
										class={[
											line.kind === 'added' && 'bg-ok/12',
											line.kind === 'removed' && 'bg-danger/12'
										]}
									>
										<td class="w-px px-2 text-right text-muted select-none">{line.old ?? ''}</td>
										<td class="w-px border-r border-line px-2 text-right text-muted select-none">
											{line.new ?? ''}
										</td>
										<td class="pr-4 whitespace-pre">
											<span
												class={[
													'inline-block w-5 text-center select-none',
													line.kind === 'added' && 'text-ok',
													line.kind === 'removed' && 'text-danger'
												]}
											>
												{markers[line.kind]}
											</span><Html tag="code" html={line.html} />
										</td>
									</tr>
								{/each}
							</tbody>
						{/each}
					</table>
				</div>
			{:else}
				<p class="px-4 py-6 text-center text-muted">{unchanged[file.status]}</p>
			{/if}
		{:else}
			<p class="px-4 py-6 text-center text-muted">{placeholders[file.patch.kind]}</p>
		{/if}
	</div>
</section>
