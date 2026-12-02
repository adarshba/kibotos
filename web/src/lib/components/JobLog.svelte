<script lang="ts">
	import { tick } from 'svelte';
	import { api, ApiError, logStreamHref, streamedChunk, streamedStatus } from '#lib/api.ts';
	import { JOB_STATES, PIPELINE_POLL_MS } from '#lib/constants.ts';
	import type { JobStatus, LogChunk } from '#lib/types';

	let {
		owner,
		repo,
		job,
		status,
		onfinish
	}: {
		owner: string;
		repo: string;
		job: number;
		status: JobStatus;
		onfinish: (status: JobStatus) => void;
	} = $props();

	let chunks: LogChunk[] = $state([]);
	let live = $state(false);
	let failure: string | undefined = $state();
	let following = $state(true);
	let box: HTMLElement | undefined = $state();
	const current = $derived(job);

	const toBottom = () => {
		if (box) box.scrollTop = box.scrollHeight;
		following = true;
	};

	const onscroll = () => {
		if (box) following = box.scrollHeight - box.scrollTop - box.clientHeight < 8;
	};

	$effect(() => {
		const id = current;
		let last = -1;
		let stopped = false;
		let stream: EventSource | undefined;
		let timer: ReturnType<typeof setTimeout> | undefined;
		chunks = [];
		failure = undefined;

		const take = (incoming: LogChunk[]) => {
			const fresh = incoming.filter(({ seq }) => seq > last);
			if (!fresh.length) return;
			last = Math.max(last, ...fresh.map(({ seq }) => seq));
			const stick = following;
			chunks.push(...fresh);
			if (stick) void tick().then(toBottom);
		};

		const catchUp = async () => {
			for (;;) {
				const page = await api.jobLog(owner, repo, id, last);
				if (stopped) return undefined;
				take(page.chunks);
				if (!page.more) return page.status;
			}
		};

		const finish = (final: JobStatus) => {
			stopped = true;
			live = false;
			stream?.close();
			onfinish(final);
		};

		const poll = async () => {
			const latest = await catchUp().catch(() => undefined);
			if (stopped) return;
			if (latest && JOB_STATES[latest].finished) finish(latest);
			else timer = setTimeout(() => void poll(), PIPELINE_POLL_MS);
		};

		const follow = () => {
			live = true;
			const source = new EventSource(logStreamHref(owner, repo, id, last));
			stream = source;
			source.addEventListener('chunk', (event: MessageEvent<string>) => {
				const chunk = streamedChunk(event.data);
				if (chunk) return take([chunk]);
				source.close();
				void poll();
			});
			source.addEventListener('status', (event: MessageEvent<string>) => {
				source.close();
				const final = streamedStatus(event.data);
				if (final) finish(final);
				else void poll();
			});
			source.addEventListener('error', () => {
				if (source.readyState === EventSource.CLOSED && !stopped) void poll();
			});
		};

		catchUp().then(
			(latest) => {
				if (latest && !JOB_STATES[latest].finished) follow();
			},
			(caught: unknown) => {
				failure =
					caught instanceof ApiError
						? caught.message
						: 'The log couldn’t be loaded. Reload the page.';
			}
		);

		return () => {
			stopped = true;
			stream?.close();
			clearTimeout(timer);
		};
	});

	const waiting = $derived(status === 'pending' || status === 'queued');
</script>

<section aria-labelledby="log-heading" class="flex flex-col gap-2">
	<div class="flex flex-wrap items-center justify-between gap-2">
		<h3 id="log-heading" class="text-lg font-semibold">Log</h3>
		{#if live}
			<p class="flex items-center gap-2 text-sm text-muted">
				<span class="size-2 animate-pulse rounded-full bg-ok" aria-hidden="true"></span>
				Streaming
			</p>
		{/if}
	</div>
	{#if failure}
		<p class="text-sm font-semibold text-danger" role="alert">{failure}</p>
	{/if}
	<div class="relative">
		<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
		<div
			bind:this={box}
			{onscroll}
			role="region"
			aria-label="Job output"
			tabindex="0"
			class="max-h-[70vh] min-h-32 overflow-auto rounded-md border border-line bg-masthead px-4 py-3 text-on-masthead"
		>
			{#if chunks.length}
				<pre
					class="font-mono text-sm leading-relaxed break-all whitespace-pre-wrap">{#each chunks as chunk (chunk.seq)}<span
							>{chunk.text}</span
						>{/each}</pre>
			{:else if !failure}
				<p class="text-sm opacity-80">
					{#if waiting}
						Waiting for a runner to pick this job up…
					{:else if live || status === 'running'}
						Waiting for output…
					{:else}
						This job wrote no output.
					{/if}
				</p>
			{/if}
		</div>
		{#if !following && chunks.length}
			<button
				type="button"
				class="button absolute right-3 bottom-3 border-on-masthead py-1 text-sm shadow-lg"
				onclick={toBottom}
			>
				Jump to bottom
			</button>
		{/if}
	</div>
</section>
