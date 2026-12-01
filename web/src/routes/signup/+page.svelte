<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { api } from '#lib/api.ts';
	import Field from '#lib/components/Field.svelte';
	import Form from '#lib/components/Form.svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	let username = $state('');
	let email = $state('');
	let displayName = $state('');
	let password = $state('');

	const submit = async () => {
		await api.signup({
			username: username.trim(),
			email: email.trim(),
			password,
			display_name: displayName.trim() || undefined
		});
		await goto(resolve('/'), { invalidateAll: true });
	};
</script>

<svelte:head>
	<title>Create an account – kibotos</title>
</svelte:head>

<div class="mx-auto max-w-sm px-4 py-12">
	<h1 class="mb-6 text-3xl font-bold">Create an account</h1>
	{#if data.meta.signup === 'open'}
		<Form {submit} class="panel flex flex-col gap-4">
			{#snippet children(pending)}
				<Field
					name="username"
					label="Username"
					hint="Lowercase letters, digits, dots, dashes and underscores. It appears in your repository URLs."
				>
					{#snippet children(field)}
						<input
							{...field}
							bind:value={username}
							autocomplete="username"
							autocapitalize="none"
							spellcheck="false"
							required
							maxlength="63"
							pattern="[a-z0-9][a-z0-9._\-]*"
							class="input"
						/>
					{/snippet}
				</Field>
				<Field name="email" label="Email">
					{#snippet children(field)}
						<input
							{...field}
							bind:value={email}
							type="email"
							autocomplete="email"
							required
							class="input"
						/>
					{/snippet}
				</Field>
				<Field name="display_name" label="Display name (optional)">
					{#snippet children(field)}
						<input
							{...field}
							bind:value={displayName}
							autocomplete="name"
							maxlength="100"
							class="input"
						/>
					{/snippet}
				</Field>
				<Field name="password" label="Password" hint="At least 10 characters.">
					{#snippet children(field)}
						<input
							{...field}
							bind:value={password}
							type="password"
							autocomplete="new-password"
							required
							minlength="10"
							maxlength="1024"
							class="input"
						/>
					{/snippet}
				</Field>
				<button type="submit" class="button" disabled={pending}>
					{pending ? 'Creating account…' : 'Create account'}
				</button>
			{/snippet}
		</Form>
	{:else}
		<p class="panel">Sign-up is closed. Ask an administrator to create your account.</p>
	{/if}
	<p class="mt-4 text-center text-muted">
		Already have an account?
		<a href={resolve('/login')} class="font-semibold text-ink underline underline-offset-2">
			Sign in
		</a>
	</p>
</div>
