<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { api } from '#lib/api.ts';
	import Field from '#lib/components/Field.svelte';
	import Form from '#lib/components/Form.svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	let login = $state('');
	let password = $state('');

	const submit = async () => {
		await api.login({ login: login.trim(), password });
		// next already includes the base path (see loginHref); resolve() would prefix it again and rejects a plain string.
		// eslint-disable-next-line svelte/no-navigation-without-resolve
		await goto(data.next, { invalidateAll: true });
	};
</script>

<svelte:head>
	<title>Sign in – kibotos</title>
</svelte:head>

<div class="mx-auto max-w-sm px-4 py-12">
	<h1 class="mb-6 text-3xl font-bold">Sign in</h1>
	<Form {submit} class="panel flex flex-col gap-4">
		{#snippet children(pending)}
			<Field name="login" label="Username or email">
				{#snippet children(field)}
					<input
						{...field}
						bind:value={login}
						autocomplete="username"
						autocapitalize="none"
						spellcheck="false"
						required
						class="input"
					/>
				{/snippet}
			</Field>
			<Field name="password" label="Password">
				{#snippet children(field)}
					<input
						{...field}
						bind:value={password}
						type="password"
						autocomplete="current-password"
						required
						class="input"
					/>
				{/snippet}
			</Field>
			<button type="submit" class="button" disabled={pending}>
				{pending ? 'Signing in…' : 'Sign in'}
			</button>
		{/snippet}
	</Form>
	{#if data.meta?.signup === 'open'}
		<p class="mt-4 text-center text-muted">
			New here?
			<a href={resolve('/signup')} class="font-semibold text-ink underline underline-offset-2">
				Create an account
			</a>
		</p>
	{/if}
</div>
