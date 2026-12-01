<script lang="ts">
	import type { Visibility } from '#lib/types';

	let { value = $bindable() }: { value: Visibility } = $props();

	const options = [
		{ value: 'private', label: 'Private', hint: 'Only you and people you add can see it.' },
		{ value: 'public', label: 'Public', hint: 'Anyone who can reach this server can read it.' }
	] as const satisfies readonly { value: Visibility; label: string; hint: string }[];
</script>

<fieldset class="flex flex-col gap-2">
	<legend class="mb-1 font-semibold">Visibility</legend>
	{#each options as option (option.value)}
		<label class="flex items-start gap-2">
			<input
				type="radio"
				name="visibility"
				bind:group={value}
				value={option.value}
				class="mt-1.5"
			/>
			<span>
				<span class="font-semibold">{option.label}</span>
				<span class="block text-sm text-muted">{option.hint}</span>
			</span>
		</label>
	{/each}
</fieldset>
