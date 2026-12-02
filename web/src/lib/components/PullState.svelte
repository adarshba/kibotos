<script lang="ts">
	import { PULL_STATES } from '#lib/constants.ts';
	import type { PullState } from '#lib/types';

	let {
		state,
		badge = false,
		class: classes
	}: { state: PullState; badge?: boolean; class?: string } = $props();

	const label = $derived(PULL_STATES.find((option) => option.state === state)?.label);
</script>

<span
	class={[
		'inline-flex shrink-0 items-center gap-1.5',
		state === 'open' && 'text-ok',
		state === 'merged' && 'text-code-type',
		state === 'declined' && 'text-danger',
		badge && 'rounded-full border border-current px-2.5 py-0.5 text-sm font-semibold',
		classes
	]}
>
	<svg viewBox="0 0 16 16" class="size-4" aria-hidden="true">
		<g fill="none" stroke="currentColor" stroke-width="1.5">
			<circle cx="4.5" cy="3.5" r="1.75" />
			<circle cx="4.5" cy="12.5" r="1.75" />
			{#if state === 'merged'}
				<circle cx="11.5" cy="8" r="1.75" />
				<path d="M4.5 5.25v5.5M4.5 5.5c0 2.5 2.5 2.5 5.25 2.5" />
			{:else if state === 'declined'}
				<path d="M4.5 5.25v5.5m5-8 4 4m0-4-4 4" />
			{:else}
				<circle cx="11.5" cy="12.5" r="1.75" />
				<path d="M4.5 5.25v5.5m7 0V6.5a2 2 0 0 0-2-2H7.5" />
			{/if}
		</g>
	</svg>
	<span class={badge ? undefined : 'sr-only'}>{label}</span>
</span>
