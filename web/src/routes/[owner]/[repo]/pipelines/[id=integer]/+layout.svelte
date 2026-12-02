<script lang="ts">
	import { invalidate } from '$app/navigation';
	import { JOB_STATES, PIPELINE_POLL_MS } from '#lib/constants.ts';
	import type { LayoutProps } from './$types';

	let { data, children }: LayoutProps = $props();

	const running = $derived(!JOB_STATES[data.pipeline.status].finished);

	$effect(() => {
		if (!running) return;
		const timer = setInterval(() => void invalidate('kibotos:pipeline'), PIPELINE_POLL_MS);
		return () => clearInterval(timer);
	});
</script>

{@render children()}
