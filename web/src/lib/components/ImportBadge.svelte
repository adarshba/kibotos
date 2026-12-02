<script lang="ts">
	import { IMPORT_STATES } from '#lib/constants.ts';
	import type { ImportItemStatus, ImportStatus } from '#lib/types';

	let { status, class: classes }: { status: ImportStatus | ImportItemStatus; class?: string } =
		$props();

	const state = $derived(IMPORT_STATES[status]);
</script>

<span
	class={[
		'badge inline-flex shrink-0 items-center gap-1 border-current',
		state.tone === 'ok' && 'text-ok',
		state.tone === 'bad' && 'text-danger',
		state.tone === 'warn' && 'text-accent',
		state.tone === 'busy' && 'text-ink',
		(state.tone === 'idle' || state.tone === 'off') && 'text-muted',
		classes
	]}
>
	{#if state.tone === 'busy'}
		<svg viewBox="0 0 16 16" class="size-3 animate-spin text-accent" aria-hidden="true">
			<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round">
				<circle cx="8" cy="8" r="6" opacity="0.3" />
				<path d="M8 2a6 6 0 0 1 6 6" />
			</g>
		</svg>
	{/if}
	{state.label}
</span>
