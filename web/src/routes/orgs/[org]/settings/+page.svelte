<script lang="ts">
	import { refreshAll } from '$app/navigation';
	import { api } from '#lib/api.ts';
	import Field from '#lib/components/Field.svelte';
	import Form from '#lib/components/Form.svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const org = $derived(data.org);

	let displayName = $derived(data.org.display_name);
	let description = $derived(data.org.description);
	let saved = $state(false);

	const save = async () => {
		saved = false;
		await api.updateOrg(org.name, {
			display_name: displayName.trim(),
			description: description.trim()
		});
		await refreshAll();
		saved = true;
	};
</script>

<svelte:head>
	<title>Settings – {org.name} – kibotos</title>
</svelte:head>

<section aria-labelledby="profile-heading" class="max-w-2xl">
	<h2 id="profile-heading" class="mb-4 text-xl font-semibold">Profile</h2>
	<Form submit={save} class="panel flex flex-col gap-4">
		{#snippet children(pending)}
			<Field name="display_name" label="Display name">
				{#snippet children(field)}
					<input {...field} bind:value={displayName} maxlength="100" class="input" />
				{/snippet}
			</Field>
			<Field name="description" label="Description">
				{#snippet children(field)}
					<textarea {...field} bind:value={description} rows="3" maxlength="500" class="input"
					></textarea>
				{/snippet}
			</Field>
			<div class="flex flex-wrap items-center gap-4">
				<button type="submit" class="button" disabled={pending}>
					{pending ? 'Saving…' : 'Save changes'}
				</button>
				<p role="status" class="text-sm text-ok">{saved ? 'Changes saved.' : ''}</p>
			</div>
		{/snippet}
	</Form>
</section>
