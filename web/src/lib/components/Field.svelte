<script lang="ts">
	import type { Snippet } from 'svelte';
	import { formState } from '#lib/constants.ts';
	import type { FieldProps } from '#lib/types';

	let {
		name,
		label,
		hint,
		children
	}: { name: string; label: string; hint?: string; children: Snippet<[FieldProps]> } = $props();

	const id = $props.id();
	const form = formState();

	$effect(() => form.claim(name));

	const failure = $derived(form.failure?.field === name ? form.failure : undefined);
	const describedBy = $derived(
		[hint && `${id}-hint`, failure && `${id}-error`].filter(Boolean).join(' ') || undefined
	);
</script>

<div class="flex flex-col gap-1">
	<label for={id} class="font-semibold">{label}</label>
	{@render children({
		id,
		name,
		'aria-invalid': failure ? true : undefined,
		'aria-describedby': describedBy
	})}
	{#if hint}
		<p id="{id}-hint" class="text-sm text-muted">{hint}</p>
	{/if}
	{#if failure}
		<p id="{id}-error" class="text-sm font-semibold text-danger">{failure.message}</p>
	{/if}
</div>
