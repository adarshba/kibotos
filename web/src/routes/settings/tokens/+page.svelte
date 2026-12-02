<script lang="ts">
	import { refreshAll } from '$app/navigation';
	import { api, ApiError } from '#lib/api.ts';
	import CopyButton from '#lib/components/CopyButton.svelte';
	import Field from '#lib/components/Field.svelte';
	import Form from '#lib/components/Form.svelte';
	import { SCOPES, TOKEN_LIFETIMES } from '#lib/constants.ts';
	import { relativeTime } from '#lib/format.ts';
	import type { CreatedToken, Scope } from '#lib/types';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	let name = $state('');
	let scopes: Scope[] = $state(['repo:read']);
	let days: number = $state(90);
	let created: CreatedToken | undefined = $state();
	let revoking: number | undefined = $state();
	let cancelled: number | undefined = $state();

	const grantable = $derived(SCOPES.filter((option) => !option.admin || data.viewer.is_admin));

	const create = async () => {
		if (scopes.length === 0) throw new ApiError(422, 'invalid', 'Choose at least one scope.');
		created = undefined;
		created = await api.createToken({
			name: name.trim(),
			scopes,
			expires_at: days ? new Date(Date.now() + days * 86_400_000).toISOString() : undefined
		});
		name = '';
		await refreshAll();
	};

	const revoke = async (id: number) => {
		await api.revokeToken(id);
		if (created?.token.id === id) created = undefined;
		revoking = undefined;
		await refreshAll();
	};

	const expired = (expiresAt: string | null) =>
		expiresAt !== null && Date.parse(expiresAt) <= Date.now();
</script>

<svelte:head>
	<title>Access tokens – kibotos</title>
</svelte:head>

<section aria-labelledby="create-heading">
	<h2 id="create-heading" class="mb-1 text-xl font-semibold">Access tokens</h2>
	<p class="mb-4 text-muted">
		Tokens let scripts and git over HTTPS act as you. Send one as a bearer token, or as the password
		when git asks.
	</p>

	{#if created}
		<div class="mb-6 rounded-md border border-ok bg-surface p-4 sm:p-6" role="status">
			<h3 class="font-sans font-semibold text-ok">Token “{created.token.name}” created</h3>
			<p class="mt-1 mb-3 text-sm">Copy it now. You won’t be able to see it again.</p>
			<div class="flex items-stretch overflow-hidden rounded-md border border-line">
				<input
					readonly
					value={created.secret}
					aria-label="New token"
					class="min-w-0 flex-1 bg-band px-3 py-2 font-mono text-sm"
					onfocus={(event) => event.currentTarget.select()}
				/>
				<CopyButton text={created.secret} label="new token" class="border-l" />
			</div>
		</div>
	{/if}

	<Form submit={create} class="panel flex flex-col gap-5">
		{#snippet children(pending)}
			<Field name="name" label="Name" hint="What uses it, like “laptop” or “deploy script”.">
				{#snippet children(field)}
					<input {...field} bind:value={name} required maxlength="100" class="input" />
				{/snippet}
			</Field>
			<fieldset class="flex flex-col gap-2">
				<legend class="mb-1 font-semibold">Scopes</legend>
				{#each grantable as option (option.scope)}
					<label class="flex items-center gap-2">
						<input type="checkbox" bind:group={scopes} value={option.scope} />
						<span>
							{option.label} <code class="font-mono text-sm text-muted">{option.scope}</code>
						</span>
					</label>
				{/each}
			</fieldset>
			<Field name="expires_at" label="Expires">
				{#snippet children(field)}
					<select {...field} bind:value={days} class="input sm:w-48">
						{#each TOKEN_LIFETIMES as lifetime (lifetime.days)}
							<option value={lifetime.days}>{lifetime.label}</option>
						{/each}
					</select>
				{/snippet}
			</Field>
			<button type="submit" class="button self-start" disabled={pending}>
				{pending ? 'Creating…' : 'Create token'}
			</button>
		{/snippet}
	</Form>
</section>

<section aria-labelledby="list-heading">
	<h2 id="list-heading" class="mb-4 text-xl font-semibold">Your tokens</h2>
	{#if data.tokens.length}
		<ul class="divide-y divide-line rounded-md border border-line bg-surface">
			{#each data.tokens as token (token.id)}
				<li class="flex flex-col gap-3 px-4 py-4 sm:flex-row sm:items-start sm:justify-between">
					<div class="min-w-0">
						<p class="font-semibold break-words">
							{token.name}
							{#if expired(token.expires_at)}
								<span class="badge ml-1 border-danger text-danger">Expired</span>
							{/if}
						</p>
						<p class="mt-1 flex flex-wrap gap-1">
							{#each token.scopes as scope (scope)}
								<code class="rounded bg-band px-1.5 font-mono text-xs">{scope}</code>
							{/each}
						</p>
						<p class="mt-1 text-sm text-muted">
							Created <time datetime={token.created_at}>{relativeTime(token.created_at)}</time>
							·
							{#if token.expires_at}
								{expired(token.expires_at) ? 'expired' : 'expires'}
								<time datetime={token.expires_at}>{relativeTime(token.expires_at)}</time>
							{:else}
								never expires
							{/if}
							·
							{#if token.last_used_at}
								last used <time datetime={token.last_used_at}>
									{relativeTime(token.last_used_at)}
								</time>
							{:else}
								never used
							{/if}
						</p>
					</div>
					<Form
						submit={() => revoke(token.id)}
						class="flex shrink-0 flex-col items-start gap-2 sm:items-end"
					>
						{#snippet children(pending)}
							{#if revoking === token.id}
								<div class="flex gap-2">
									<button
										type="submit"
										class="button button-danger py-1"
										disabled={pending}
										{@attach (node: HTMLElement) => node.focus()}
									>
										Revoke {token.name}
									</button>
									<button
										type="button"
										class="button button-quiet py-1"
										onclick={() => ([cancelled, revoking] = [revoking, undefined])}
									>
										Cancel
									</button>
								</div>
							{:else}
								<button
									type="button"
									class="button button-quiet py-1"
									{@attach (node: HTMLElement) => {
										if (cancelled !== token.id) return;
										cancelled = undefined;
										node.focus();
									}}
									onclick={() => (revoking = token.id)}
								>
									Revoke<span class="sr-only"> {token.name}</span>
								</button>
							{/if}
						{/snippet}
					</Form>
				</li>
			{/each}
		</ul>
	{:else}
		<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
			You have no access tokens.
		</p>
	{/if}
</section>
