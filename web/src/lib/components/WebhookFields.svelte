<script lang="ts">
	import Field from '#lib/components/Field.svelte';
	import { WEBHOOK_EVENTS, WEBHOOK_SECRET, formState } from '#lib/constants.ts';
	import type { HookEvent } from '#lib/types';

	let {
		url = $bindable(),
		events = $bindable(),
		secret = $bindable(),
		active = $bindable(),
		secretHint
	}: {
		url: string;
		events: HookEvent[];
		secret: string;
		active: boolean;
		secretHint: string;
	} = $props();

	const form = formState();

	$effect(() => form.claim('events'));

	const failure = $derived(form.failure?.field === 'events' ? form.failure : undefined);
</script>

<Field
	name="url"
	label="Payload URL"
	hint="kibotos sends a POST with a JSON body here. Private and loopback addresses are refused."
>
	{#snippet children(field)}
		<input
			{...field}
			type="url"
			bind:value={url}
			required
			maxlength="2048"
			autocomplete="off"
			spellcheck="false"
			placeholder="https://ci.example.com/hooks/kibotos"
			class="input font-mono text-sm"
		/>
	{/snippet}
</Field>
<fieldset class="flex flex-col gap-2" aria-describedby={failure ? 'events-error' : undefined}>
	<legend class="mb-1 font-semibold">Events</legend>
	{#each WEBHOOK_EVENTS as option (option.event)}
		<label class="flex items-start gap-2">
			<input type="checkbox" bind:group={events} value={option.event} class="mt-1.5" />
			<span>
				<span class="font-semibold">{option.label}</span>
				<span class="block text-sm text-muted">{option.hint}</span>
			</span>
		</label>
	{/each}
	{#if failure}
		<p id="events-error" class="text-sm font-semibold text-danger">{failure.message}</p>
	{/if}
</fieldset>
<Field name="secret" label="Secret" hint={secretHint}>
	{#snippet children(field)}
		<input
			{...field}
			type="password"
			bind:value={secret}
			minlength={WEBHOOK_SECRET.min}
			maxlength={WEBHOOK_SECRET.max}
			autocomplete="new-password"
			spellcheck="false"
			class="input font-mono text-sm"
		/>
	{/snippet}
</Field>
<label class="flex items-center gap-2">
	<input type="checkbox" bind:checked={active} />
	Active
</label>
