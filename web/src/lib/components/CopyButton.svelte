<script lang="ts">
	import type { Copy } from '#lib/types';

	let { text, label, class: classes }: { text: string; label: string; class?: string } = $props();

	let copy: Copy = $state('idle');

	const labels: Record<Copy, string> = {
		idle: 'Copy',
		copied: 'Copied',
		failed: 'Copy failed'
	};

	let reset: ReturnType<typeof setTimeout> | undefined;

	$effect(() => () => clearTimeout(reset));

	const copyText = () =>
		Promise.resolve()
			.then(() => navigator.clipboard.writeText(text))
			.then(() => (copy = 'copied'))
			.catch(() => (copy = 'failed'))
			.finally(() => {
				clearTimeout(reset);
				reset = setTimeout(() => (copy = 'idle'), 2000);
			});
</script>

<button
	type="button"
	class={[
		'flex shrink-0 items-center gap-1 border-line bg-surface px-3 text-sm font-semibold text-ink hover:bg-canvas',
		classes
	]}
	onclick={copyText}
>
	<svg viewBox="0 0 16 16" class="size-4" aria-hidden="true">
		<rect
			x="5"
			y="5"
			width="9"
			height="9"
			rx="1.5"
			fill="none"
			stroke="currentColor"
			stroke-width="1.5"
		/>
		<path
			d="M11 3.5V3a1 1 0 0 0-1-1H3a1 1 0 0 0-1 1v7a1 1 0 0 0 1 1h.5"
			fill="none"
			stroke="currentColor"
			stroke-width="1.5"
		/>
	</svg>
	<span aria-live="polite">{labels[copy]}</span>
	<span class="sr-only">{label}</span>
</button>
