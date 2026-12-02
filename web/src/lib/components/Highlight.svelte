<script lang="ts">
	import type { Segment } from '#lib/types';

	let { segments }: { segments: Segment[] } = $props();
</script>

{#each segments as segment, index (index)}{#if segment.hit}<mark
			class="rounded-sm bg-accent/25 px-0.5 text-ink"
		>
			{segment.text}
		</mark>{:else}{segment.text}{/if}{/each}
