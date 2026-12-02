<script lang="ts">
	import { refreshAll } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { api, ApiError } from '#lib/api.ts';
	import CopyButton from '#lib/components/CopyButton.svelte';
	import DeliveryBadge from '#lib/components/DeliveryBadge.svelte';
	import Form from '#lib/components/Form.svelte';
	import WebhookFields from '#lib/components/WebhookFields.svelte';
	import { WEBHOOK_EVENTS } from '#lib/constants.ts';
	import { relativeTime } from '#lib/format.ts';
	import type { CreatedWebhook, HookEvent } from '#lib/types';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const repo = $derived(data.repo);

	let url = $state('');
	let events: HookEvent[] = $state(['push']);
	let secret = $state('');
	let active = $state(true);
	let created: CreatedWebhook | undefined = $state();

	const create = async () => {
		if (events.length === 0) {
			throw new ApiError(422, 'invalid', 'Choose at least one event.', 'events');
		}
		created = undefined;
		created = await api.createHook(repo.owner, repo.name, {
			url: url.trim(),
			events,
			secret: secret || undefined,
			active
		});
		url = '';
		secret = '';
		events = ['push'];
		active = true;
		await refreshAll();
	};

	const eventLabel = (event: HookEvent) =>
		WEBHOOK_EVENTS.find((option) => option.event === event)?.label ?? event;
</script>

<svelte:head>
	<title>Webhooks – {repo.owner}/{repo.name} – kibotos</title>
</svelte:head>

<div class="flex max-w-3xl flex-col gap-10">
	<section aria-labelledby="hooks-heading">
		<h2 id="hooks-heading" class="mb-1 text-xl font-semibold">Webhooks</h2>
		<p class="mb-4 text-muted">
			kibotos POSTs a signed JSON payload to each URL when the events it subscribes to happen. Check
			the <code class="font-mono text-sm">X-Kibotos-Signature-256</code> header, an HMAC-SHA256 of
			the body under the secret, and dedupe on
			<code class="font-mono text-sm">X-Kibotos-Delivery</code>.
		</p>
		{#if data.hooks.length}
			<ul class="divide-y divide-line rounded-md border border-line bg-surface">
				{#each data.hooks as hook (hook.id)}
					<li class="flex flex-col gap-2 px-4 py-4 sm:flex-row sm:items-start sm:justify-between">
						<div class="min-w-0">
							<a
								href={resolve('/[owner]/[repo]/settings/webhooks/[id=integer]', {
									owner: repo.owner,
									repo: repo.name,
									id: hook.id
								})}
								class="rounded-sm font-mono text-sm font-semibold break-all text-ink hover:underline"
							>
								{hook.url}
							</a>
							<p class="mt-1 flex flex-wrap gap-1">
								{#each hook.events as event (event)}
									<span class="badge">{eventLabel(event)}</span>
								{/each}
							</p>
							{#if hook.disabled_reason}
								<p class="mt-1 text-sm text-danger">Turned off: {hook.disabled_reason}</p>
							{:else if !hook.active}
								<p class="mt-1 text-sm text-muted">Inactive</p>
							{/if}
						</div>
						<p class="flex shrink-0 items-center gap-2 text-sm text-muted">
							{#if hook.last_delivery}
								<DeliveryBadge delivery={hook.last_delivery} />
								<time datetime={hook.last_delivery.created_at}>
									{relativeTime(hook.last_delivery.created_at)}
								</time>
							{:else}
								No deliveries yet
							{/if}
						</p>
					</li>
				{/each}
			</ul>
		{:else}
			<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
				This repository has no webhooks.
			</p>
		{/if}
	</section>

	<section aria-labelledby="add-hook-heading">
		<h2 id="add-hook-heading" class="mb-4 text-xl font-semibold">Add a webhook</h2>
		{#if created}
			<div class="mb-6 rounded-md border border-ok bg-surface p-4 sm:p-6" role="status">
				<h3 class="font-sans font-semibold text-ok">Webhook to {created.webhook.url} added</h3>
				<p class="mt-1 mb-3 text-sm">
					Copy its secret now. You won’t be able to see it again; set a new one if you lose it.
				</p>
				<div class="flex items-stretch overflow-hidden rounded-md border border-line">
					<input
						readonly
						value={created.secret}
						aria-label="Webhook secret"
						class="min-w-0 flex-1 bg-band px-3 py-2 font-mono text-sm"
						onfocus={(event) => event.currentTarget.select()}
					/>
					<CopyButton text={created.secret} label="webhook secret" class="border-l" />
				</div>
			</div>
		{/if}
		<Form submit={create} class="panel flex flex-col gap-5">
			{#snippet children(pending)}
				<WebhookFields
					bind:url
					bind:events
					bind:secret
					bind:active
					secretHint="16 to 256 characters. Leave it empty and kibotos generates one."
				/>
				<button type="submit" class="button self-start" disabled={pending}>
					{pending ? 'Adding…' : 'Add webhook'}
				</button>
			{/snippet}
		</Form>
	</section>
</div>
