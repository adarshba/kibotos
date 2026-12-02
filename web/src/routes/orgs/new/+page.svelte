<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { api } from '#lib/api.ts';
	import Field from '#lib/components/Field.svelte';
	import Form from '#lib/components/Form.svelte';

	let name = $state('');
	let displayName = $state('');
	let description = $state('');

	const submit = async () => {
		const org = await api.createOrg({
			name: name.trim(),
			display_name: displayName.trim() || undefined,
			description: description.trim() || undefined
		});
		await goto(resolve('/[owner]', { owner: org.name }), { invalidateAll: true });
	};
</script>

<svelte:head>
	<title>New organization – kibotos</title>
</svelte:head>

<div class="mx-auto max-w-2xl px-4 py-8 sm:px-6">
	<h1 class="mb-2 text-3xl font-bold">New organization</h1>
	<p class="mb-6 text-muted">
		An organization owns repositories together. Its members get their role on every repository it
		owns, and its teams share chosen repositories.
	</p>
	<Form {submit} class="panel flex flex-col gap-5">
		{#snippet children(pending)}
			<Field
				name="name"
				label="Name"
				hint="Lowercase letters, digits, dots, dashes and underscores. Users and organizations share names, so the URL will be /{name.trim() ||
					'name'}."
			>
				{#snippet children(field)}
					<input
						{...field}
						bind:value={name}
						autocomplete="off"
						autocapitalize="none"
						spellcheck="false"
						required
						maxlength="63"
						pattern="[a-z0-9][a-z0-9._\-]*"
						class="input"
					/>
				{/snippet}
			</Field>
			<Field name="display_name" label="Display name (optional)">
				{#snippet children(field)}
					<input {...field} bind:value={displayName} maxlength="100" class="input" />
				{/snippet}
			</Field>
			<Field name="description" label="Description (optional)">
				{#snippet children(field)}
					<textarea {...field} bind:value={description} rows="3" maxlength="500" class="input"
					></textarea>
				{/snippet}
			</Field>
			<p class="text-sm text-muted">You become its first owner.</p>
			<button type="submit" class="button self-start" disabled={pending}>
				{pending ? 'Creating…' : 'Create organization'}
			</button>
		{/snippet}
	</Form>
</div>
