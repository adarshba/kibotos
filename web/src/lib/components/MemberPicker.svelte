<script lang="ts">
	import { untrack } from 'svelte';
	import { formState } from '#lib/constants.ts';

	let {
		name,
		legend,
		hint,
		empty,
		candidates,
		selected = $bindable()
	}: {
		name: string;
		legend: string;
		hint?: string;
		empty: string;
		candidates: string[];
		selected: string[];
	} = $props();

	const id = $props.id();
	const held = untrack(() => [...selected]);
	const outsiders = $derived(held.filter((user) => !candidates.includes(user)));
	const form = formState();

	$effect(() => form.claim(name));

	const failure = $derived(form.failure?.field === name ? form.failure : undefined);
	const describedBy = $derived(
		[hint && `${id}-hint`, failure && `${id}-error`].filter(Boolean).join(' ') || undefined
	);
</script>

<fieldset class="flex min-w-0 flex-col gap-1 text-sm" aria-describedby={describedBy}>
	<legend class="mb-1 text-base font-semibold">{legend}</legend>
	{#if candidates.length || outsiders.length}
		<div
			class="flex max-h-64 flex-col gap-1 overflow-y-auto rounded-md border border-line bg-surface p-2"
		>
			{#each candidates as candidate (candidate)}
				<label class="flex items-center gap-2 break-all">
					<input type="checkbox" {name} bind:group={selected} value={candidate} />
					{candidate}
				</label>
			{/each}
			{#each outsiders as outsider (outsider)}
				<label class="flex items-center gap-2 break-all">
					<input type="checkbox" {name} bind:group={selected} value={outsider} />
					{outsider}
					<span class="text-muted">(not a member)</span>
				</label>
			{/each}
		</div>
	{:else}
		<p class="text-muted">{empty}</p>
	{/if}
	{#if hint}
		<p id="{id}-hint" class="text-muted">{hint}</p>
	{/if}
	{#if failure}
		<p id="{id}-error" class="font-semibold text-danger">{failure.message}</p>
	{/if}
</fieldset>
