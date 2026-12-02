<script lang="ts">
	import { JOB_STATES } from '#lib/constants.ts';
	import type { JobStatus } from '#lib/types';

	let {
		status,
		href,
		label,
		compact = false,
		class: classes
	}: {
		status: JobStatus;
		href?: string;
		label?: string;
		compact?: boolean;
		class?: string;
	} = $props();

	const state = $derived(JOB_STATES[status]);
	const text = $derived(label ? `${label}: ${state.label}` : state.label);
</script>

<svelte:element
	this={href ? 'a' : 'span'}
	{href}
	title={compact ? text : undefined}
	class={[
		'inline-flex shrink-0 items-center gap-1.5 rounded-sm',
		state.tone === 'ok' && 'text-ok',
		state.tone === 'bad' && 'text-danger',
		(state.tone === 'idle' || state.tone === 'off') && 'text-muted',
		state.tone === 'busy' && 'text-ink',
		href && 'hover:underline',
		classes
	]}
>
	<svg
		viewBox="0 0 16 16"
		class={['size-4 shrink-0', state.tone === 'busy' && 'animate-spin text-accent']}
		aria-hidden="true"
	>
		<g fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round">
			{#if status === 'running'}
				<circle cx="8" cy="8" r="6" opacity="0.3" />
				<path d="M8 2a6 6 0 0 1 6 6" />
			{:else}
				<circle cx="8" cy="8" r="6.25" />
				{#if status === 'succeeded'}
					<path d="m5.25 8.25 2 2 3.5-4" stroke-linejoin="round" />
				{:else if status === 'failed'}
					<path d="m5.75 5.75 4.5 4.5m0-4.5-4.5 4.5" />
				{:else if status === 'canceled'}
					<path d="m4 12 8-8" />
				{:else if status === 'skipped'}
					<path d="M5.25 8h5.5" />
				{:else}
					<path d="M8 4.75V8l2 1.5" stroke-linejoin="round" />
				{/if}
			{/if}
		</g>
	</svg>
	<span class={compact ? 'sr-only' : 'font-semibold'}>
		{#if label}<span class="sr-only">{label}: </span>{/if}{state.label}
	</span>
</svelte:element>
