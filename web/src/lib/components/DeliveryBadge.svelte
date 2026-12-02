<script lang="ts">
	import { DELIVERY_STATES } from '#lib/constants.ts';
	import type { DeliverySummary } from '#lib/types';

	let { delivery }: { delivery: Pick<DeliverySummary, 'status' | 'response_status'> } = $props();

	const state = $derived(DELIVERY_STATES[delivery.status]);
</script>

<span
	class={[
		'badge inline-flex shrink-0 items-center gap-1 border-current',
		state.tone === 'ok' && 'text-ok',
		state.tone === 'bad' && 'text-danger',
		state.tone === 'busy' && 'text-ink',
		state.tone === 'idle' && 'text-muted'
	]}
>
	{state.label}
	{#if delivery.response_status !== null}
		<span class="font-mono">{delivery.response_status}</span>
	{/if}
</span>
