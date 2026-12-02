<script lang="ts">
	import type { Snippet } from 'svelte';
	import Html from '#lib/components/Html.svelte';
	import type { FileDiff, Line, PullComment } from '#lib/types';

	type Row = { kind: 'context' | 'added' | 'removed'; old: number | null; new: number | null };

	let {
		file,
		index,
		threads = [],
		composing,
		oncomment,
		notes
	}: {
		file: FileDiff;
		index: number;
		threads?: PullComment[];
		composing?: Line;
		oncomment?: (line: Line) => void;
		notes?: Snippet<[PullComment[], Line | undefined]>;
	} = $props();

	const lines = $derived(
		file.patch.kind === 'text'
			? file.patch.hunks.reduce((sum, hunk) => sum + hunk.lines.length, 0)
			: 0
	);

	let open = $derived(lines <= 400 || threads.length > 0);

	const key = (side: Line['side'], line: number | null) => `${side}:${line}`;

	const placed = $derived(
		Object.groupBy(threads, ({ anchor }) =>
			anchor && anchor.position !== null ? key(anchor.side, anchor.position) : 'unplaced'
		)
	);

	const shown = $derived(
		new Set(
			file.patch.kind === 'text'
				? file.patch.hunks.flatMap((hunk) =>
						hunk.lines.flatMap((line) => [key('old', line.old), key('new', line.new)])
					)
				: []
		)
	);

	const unplaced = $derived(
		threads.filter(
			(thread) =>
				!thread.anchor ||
				thread.anchor.position === null ||
				!shown.has(key(thread.anchor.side, thread.anchor.position))
		)
	);

	const target = (row: Row): Line | undefined => {
		if (row.kind === 'removed')
			return row.old === null ? undefined : { side: 'old', line: row.old };
		return row.new === null ? undefined : { side: 'new', line: row.new };
	};

	const at = (row: Row) => [
		...(placed[key('new', row.new)] ?? []),
		...(placed[key('old', row.old)] ?? [])
	];

	const composingAt = (row: Row) => {
		const line = target(row);
		return composing && line && composing.side === line.side && composing.line === line.line
			? composing
			: undefined;
	};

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

{#snippet commentButton(line: Line)}
	<button
		type="button"
		class="-mx-1 rounded-sm px-1 hover:bg-accent/20 hover:text-ink"
		aria-label="Comment on {line.side} line {line.line} of {file.path}"
		onclick={() => oncomment?.(line)}
	>
		{line.line}
	</button>
{/snippet}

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
				<div class="@container overflow-x-auto">
					<table class="w-full border-collapse font-mono text-sm leading-6">
						{#each file.patch.hunks as hunk (hunk.old_start + ':' + hunk.new_start)}
							<tbody>
								<tr class="bg-band/60 text-muted">
									<td colspan="3" class="px-3 whitespace-pre">
										{hunk.header}
									</td>
								</tr>
								{#each hunk.lines as line, number (number)}
									{@const spot = target(line)}
									{@const here = at(line)}
									{@const draft = composingAt(line)}
									<tr
										class={[
											line.kind === 'added' && 'bg-ok/12',
											line.kind === 'removed' && 'bg-danger/12'
										]}
									>
										<td class="w-px px-2 text-right text-muted select-none">
											{#if oncomment && spot?.side === 'old'}
												{@render commentButton(spot)}
											{:else}
												{line.old ?? ''}
											{/if}
										</td>
										<td class="w-px border-r border-line px-2 text-right text-muted select-none">
											{#if oncomment && spot?.side === 'new'}
												{@render commentButton(spot)}
											{:else}
												{line.new ?? ''}
											{/if}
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
									{#if notes && (here.length || draft)}
										<tr>
											<td colspan="3" class="border-y border-line bg-canvas p-0 font-sans">
												<div
													class="sticky left-0 flex w-[100cqi] max-w-3xl flex-col gap-3 p-3 whitespace-normal"
												>
													{@render notes(here, draft)}
												</div>
											</td>
										</tr>
									{/if}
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
		{#if notes && unplaced.length}
			<div class="flex flex-col gap-3 border-t border-line bg-canvas p-3">
				{@render notes(unplaced, undefined)}
			</div>
		{/if}
	</div>
</section>
