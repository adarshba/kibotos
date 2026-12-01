<script lang="ts">
	import type { Divergence } from '#lib/types';

	let { divergence, scale }: { divergence: Divergence; scale: number } = $props();

	const width = (count: number) => `${(count / Math.max(scale, 1)) * 100}%`;
</script>

<div
	class="grid w-full grid-cols-2 text-xs text-muted tabular-nums sm:w-44"
	title="{divergence.behind} behind, {divergence.ahead} ahead of the default branch"
>
	<div class="flex flex-col items-end gap-1 border-r border-line pr-1.5">
		<span>{divergence.behind.toLocaleString('en')} behind</span>
		<span class="h-1.5 rounded-l-sm bg-muted" style:width={width(divergence.behind)}></span>
	</div>
	<div class="flex flex-col items-start gap-1 pl-1.5">
		<span>{divergence.ahead.toLocaleString('en')} ahead</span>
		<span class="h-1.5 rounded-r-sm bg-accent" style:width={width(divergence.ahead)}></span>
	</div>
</div>
