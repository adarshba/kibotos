<script lang="ts">
	import { goto, refreshAll } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { api, ApiError } from '#lib/api.ts';
	import Field from '#lib/components/Field.svelte';
	import Form from '#lib/components/Form.svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	let displayName = $derived(data.viewer.display_name);
	let email = $derived(data.viewer.email);
	let profileSaved = $state(false);

	let currentPassword = $state('');
	let newPassword = $state('');
	let passwordChanged = $state(false);

	const saveProfile = async () => {
		profileSaved = false;
		await api.updateProfile({ display_name: displayName.trim(), email: email.trim() });
		await refreshAll();
		profileSaved = true;
	};

	const changePassword = async () => {
		passwordChanged = false;
		await api
			.changePassword({ current_password: currentPassword, new_password: newPassword })
			.catch((caught: unknown) => {
				if (caught instanceof ApiError && caught.code === 'bad_credentials') {
					throw new ApiError(
						caught.status,
						caught.code,
						'Your current password is wrong.',
						'current_password'
					);
				}
				throw caught;
			});
		currentPassword = '';
		newPassword = '';
		passwordChanged = true;
	};

	const signOutEverywhere = async () => {
		await api.signOutEverywhere();
		await goto(resolve('/login'), { invalidateAll: true });
	};
</script>

<svelte:head>
	<title>Profile – kibotos</title>
</svelte:head>

<section aria-labelledby="profile-heading">
	<h2 id="profile-heading" class="mb-1 text-xl font-semibold">Profile</h2>
	<p class="mb-4 text-muted">
		You sign in as <strong class="text-text">{data.viewer.username}</strong>. Usernames can’t be
		changed.
	</p>
	<Form submit={saveProfile} class="panel flex max-w-xl flex-col gap-4">
		{#snippet children(pending)}
			<Field name="display_name" label="Display name">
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
			<div class="flex flex-wrap items-center gap-4">
				<button type="submit" class="button" disabled={pending}>
					{pending ? 'Saving…' : 'Save profile'}
				</button>
				<p role="status" class="text-sm text-ok">{profileSaved ? 'Profile saved.' : ''}</p>
			</div>
		{/snippet}
	</Form>
</section>

<section aria-labelledby="password-heading">
	<h2 id="password-heading" class="mb-4 text-xl font-semibold">Password</h2>
	<Form submit={changePassword} class="panel flex max-w-xl flex-col gap-4">
		{#snippet children(pending)}
			<input type="text" autocomplete="username" value={data.viewer.username} hidden readonly />
			<Field name="current_password" label="Current password">
				{#snippet children(field)}
					<input
						{...field}
						bind:value={currentPassword}
						type="password"
						autocomplete="current-password"
						required
						class="input"
					/>
				{/snippet}
			</Field>
			<Field name="new_password" label="New password" hint="At least 10 characters.">
				{#snippet children(field)}
					<input
						{...field}
						bind:value={newPassword}
						type="password"
						autocomplete="new-password"
						required
						minlength="10"
						maxlength="1024"
						class="input"
					/>
				{/snippet}
			</Field>
			<div class="flex flex-wrap items-center gap-4">
				<button type="submit" class="button" disabled={pending}>
					{pending ? 'Changing…' : 'Change password'}
				</button>
				<p role="status" class="text-sm text-ok">
					{passwordChanged ? 'Password changed. Your other sessions were signed out.' : ''}
				</p>
			</div>
		{/snippet}
	</Form>
</section>

<section aria-labelledby="sessions-heading">
	<h2 id="sessions-heading" class="mb-1 text-xl font-semibold">Sessions</h2>
	<p class="mb-4 text-muted">
		Signs you out on every browser and device, including this one. Access tokens keep working.
	</p>
	<Form submit={signOutEverywhere}>
		{#snippet children(pending)}
			<button type="submit" class="button button-danger" disabled={pending}>
				Sign out everywhere
			</button>
		{/snippet}
	</Form>
</section>
