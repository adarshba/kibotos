<script lang="ts">
	import type { IssueState } from '#lib/types';

	let {
		state,
		badge = false,
		class: classes
	}: { state: IssueState; badge?: boolean; class?: string } = $props();
</script>

<span
	class={[
		'inline-flex shrink-0 items-center gap-1.5',
		state === 'open' ? 'text-ok' : 'text-muted',
		badge && 'rounded-full border border-current px-2.5 py-0.5 text-sm font-semibold',
		classes
	]}
>
	<svg viewBox="0 0 16 16" class="size-4" aria-hidden="true">
		<circle cx="8" cy="8" r="6.25" fill="none" stroke="currentColor" stroke-width="1.5" />
		{#if state === 'open'}
			<circle cx="8" cy="8" r="2" fill="currentColor" />
		{:else}
			<path d="m5.25 8.25 1.9 1.9 3.6-3.9" fill="none" stroke="currentColor" stroke-width="1.5" />
		{/if}
	</svg>
	<span class={badge ? undefined : 'sr-only'}>{state === 'open' ? 'Open' : 'Closed'}</span>
</span>
