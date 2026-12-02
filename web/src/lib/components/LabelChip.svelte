<script lang="ts">
	import { labelText } from '#lib/format.ts';
	import type { LabelChip } from '#lib/types';

	let { label, href }: { label: Pick<LabelChip, 'name' | 'color'>; href?: string } = $props();
</script>

<svelte:element
	this={href ? 'a' : 'span'}
	{href}
	class="inline-block max-w-full truncate rounded-full px-2 align-middle text-xs leading-5 font-semibold hover:underline"
	style:background-color={label.color}
	style:color={labelText(label.color)}
>
	{label.name}
</svelte:element>
