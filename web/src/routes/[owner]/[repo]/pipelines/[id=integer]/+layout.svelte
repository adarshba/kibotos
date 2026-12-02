<script lang="ts">
	import { api, poll } from '#lib/api.ts';
	import { JOB_STATES, PIPELINE_POLL_MS } from '#lib/constants.ts';
	import type { LayoutProps } from './$types';

	let { data, children }: LayoutProps = $props();

	const running = $derived(!JOB_STATES[data.pipeline.status].finished);

	$effect(() => {
		if (!running) return;
		const { repo, pipeline } = data;
		return poll(
			() => api.pipeline(repo.owner, repo.name, pipeline.id),
			pipeline,
			'kibotos:pipeline',
			PIPELINE_POLL_MS
		);
	});
</script>

{@render children()}
