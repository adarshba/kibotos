<script lang="ts">
	import { goto, refreshAll } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { SvelteMap, SvelteSet } from 'svelte/reactivity';
	import { api, ApiError, poll } from '#lib/api.ts';
	import DeliveryBadge from '#lib/components/DeliveryBadge.svelte';
	import Form from '#lib/components/Form.svelte';
	import Pager from '#lib/components/Pager.svelte';
	import WebhookFields from '#lib/components/WebhookFields.svelte';
	import { DELIVERY_STATES, PIPELINE_POLL_MS } from '#lib/constants.ts';
	import { headerLines, relativeTime } from '#lib/format.ts';
	import type { Delivery, DeliverySummary, HookEvent } from '#lib/types';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const repo = $derived(data.repo);
	const hook = $derived(data.hook);

	let url = $derived(data.hook.url);
	let events: HookEvent[] = $derived([...data.hook.events]);
	let secret = $state('');
	let active = $derived(data.hook.active);
	let saved = $state(false);
	let deleting = $state(false);
	let tested = $state(false);

	const expanded = new SvelteSet<number>();
	const details = new SvelteMap<string, Promise<Delivery>>();

	const unsettled = $derived(
		data.deliveries.deliveries.some(({ status }) => status === 'pending' || status === 'delivering')
	);

	$effect(() => {
		if (!unsettled) return;
		const { owner, name } = repo;
		const { deliveries, page } = data;
		return poll(
			() => api.deliveries(owner, name, hook.id, page),
			deliveries,
			'kibotos:deliveries',
			PIPELINE_POLL_MS
		);
	});

	const keyOf = ({ id, status, attempts }: DeliverySummary) => `${id}:${status}:${attempts}`;

	$effect(() => {
		for (const delivery of data.deliveries.deliveries) {
			const key = keyOf(delivery);
			if (expanded.has(delivery.id) && !details.has(key)) {
				details.set(key, api.delivery(repo.owner, repo.name, hook.id, delivery.id));
			}
		}
	});

	const save = async () => {
		if (events.length === 0) {
			throw new ApiError(422, 'invalid', 'Choose at least one event.', 'events');
		}
		saved = false;
		await api.updateHook(repo.owner, repo.name, hook.id, {
			url: url.trim(),
			events,
			secret: secret || undefined,
			active
		});
		secret = '';
		await refreshAll();
		saved = true;
	};

	const enable = async () => {
		await api.updateHook(repo.owner, repo.name, hook.id, { active: true });
		await refreshAll();
	};

	const test = async () => {
		tested = false;
		await api.testHook(repo.owner, repo.name, hook.id);
		await refreshAll();
		tested = true;
	};

	const redeliver = async (delivery: number) => {
		await api.redeliver(repo.owner, repo.name, hook.id, delivery);
		await refreshAll();
	};

	const remove = async () => {
		await api.deleteHook(repo.owner, repo.name, hook.id);
		await goto(
			resolve('/[owner]/[repo]/settings/webhooks', { owner: repo.owner, repo: repo.name })
		);
	};

	const eventName = ({ event, action }: DeliverySummary) => (action ? `${event}.${action}` : event);
</script>

<svelte:head>
	<title>Webhook #{hook.id} – {repo.owner}/{repo.name} – kibotos</title>
</svelte:head>

<div class="flex max-w-3xl flex-col gap-10">
	<nav aria-label="Breadcrumb" class="text-sm">
		<a
			href={resolve('/[owner]/[repo]/settings/webhooks', { owner: repo.owner, repo: repo.name })}
			class="text-ink hover:underline"
		>
			Webhooks
		</a>
		<span class="text-muted" aria-hidden="true">/</span>
		<span aria-current="page" class="font-mono break-all">{hook.url}</span>
	</nav>

	{#if hook.disabled_reason}
		<Form submit={enable} class="panel flex flex-col gap-3 border-danger">
			{#snippet children(pending)}
				<p role="alert">
					<strong class="text-danger">This webhook was turned off.</strong>
					{hook.disabled_reason}
				</p>
				<button type="submit" class="button self-start" disabled={pending}>
					{pending ? 'Turning on…' : 'Turn it back on'}
				</button>
			{/snippet}
		</Form>
	{/if}

	<section aria-labelledby="edit-heading">
		<h2 id="edit-heading" class="mb-4 text-xl font-semibold">Webhook #{hook.id}</h2>
		<Form submit={save} class="panel flex flex-col gap-5">
			{#snippet children(pending)}
				<WebhookFields
					bind:url
					bind:events
					bind:secret
					bind:active
					secretHint="Leave it empty to keep the current secret."
				/>
				<div class="flex flex-wrap items-center gap-4">
					<button type="submit" class="button" disabled={pending}>
						{pending ? 'Saving…' : 'Save webhook'}
					</button>
					<p role="status" class="text-sm text-ok">{saved ? 'Webhook saved.' : ''}</p>
				</div>
			{/snippet}
		</Form>
	</section>

	<section aria-labelledby="deliveries-heading">
		<div class="mb-4 flex flex-wrap items-start justify-between gap-3">
			<div>
				<h2 id="deliveries-heading" class="text-xl font-semibold">Recent deliveries</h2>
				<p class="text-sm text-muted">Kept for 30 days.</p>
			</div>
			<Form submit={test} class="flex flex-col items-end gap-1">
				{#snippet children(pending)}
					<button type="submit" class="button button-quiet py-1" disabled={pending}>
						{pending ? 'Sending…' : 'Send test'}
					</button>
					<p role="status" class="text-sm text-ok">{tested ? 'Ping queued.' : ''}</p>
				{/snippet}
			</Form>
		</div>
		{#if data.deliveries.deliveries.length}
			<ul class="divide-y divide-line rounded-md border border-line bg-surface">
				{#each data.deliveries.deliveries as delivery (delivery.id)}
					<li>
						<details
							ontoggle={(event) => {
								if (event.currentTarget.open) expanded.add(delivery.id);
								else expanded.delete(delivery.id);
							}}
						>
							<summary
								class="flex cursor-pointer flex-wrap items-center gap-x-3 gap-y-1 px-4 py-3 hover:bg-band"
							>
								<DeliveryBadge {delivery} />
								<span class="font-mono text-sm">{eventName(delivery)}</span>
								<span class="min-w-0 font-mono text-xs break-all text-muted">{delivery.guid}</span>
								<span class="ml-auto text-sm text-muted">
									<time datetime={delivery.created_at}>{relativeTime(delivery.created_at)}</time>
									{#if delivery.duration_ms !== null}· {delivery.duration_ms} ms{/if}
								</span>
							</summary>
							{#if expanded.has(delivery.id)}
								<div class="flex flex-col gap-4 border-t border-line px-4 py-4 text-sm">
									<p class="text-muted">
										{DELIVERY_STATES[delivery.status].label} after {delivery.attempts}
										{delivery.attempts === 1 ? 'attempt' : 'attempts'}
										{#if delivery.redelivery_of !== null}· redelivery of #{delivery.redelivery_of}{/if}
									</p>
									{#await details.get(keyOf(delivery))}
										<p class="text-muted">Loading the request and response…</p>
									{:then full}
										{#if full}
											<div class="flex min-w-0 flex-col gap-2">
												<h3 class="font-sans font-semibold">Request</h3>
												{#if full.request.headers}
													<pre
														class="overflow-x-auto rounded-md bg-band p-3 font-mono text-xs">{headerLines(
															full.request.headers
														)}</pre>
												{/if}
												<pre
													class="max-h-96 overflow-auto rounded-md bg-band p-3 font-mono text-xs">{JSON.stringify(
														full.request.body,
														null,
														2
													)}</pre>
											</div>
											<div class="flex min-w-0 flex-col gap-2">
												<h3 class="font-sans font-semibold">Response</h3>
												{#if full.error}
													<p class="font-semibold text-danger">{full.error}</p>
												{/if}
												{#if full.response}
													<p>Status <span class="font-mono">{full.response.status}</span></p>
													<pre
														class="overflow-x-auto rounded-md bg-band p-3 font-mono text-xs">{headerLines(
															full.response.headers
														)}</pre>
													{#if full.response.body}
														<pre
															class="max-h-96 overflow-auto rounded-md bg-band p-3 font-mono text-xs">{full
																.response.body}</pre>
													{/if}
													{#if full.response.truncated}
														<p class="text-muted">Only the first 16 KiB of the body was kept.</p>
													{/if}
												{:else if !full.error}
													<p class="text-muted">No response yet.</p>
												{/if}
											</div>
										{/if}
									{:catch failure}
										<p class="font-semibold text-danger" role="alert">
											{failure instanceof ApiError
												? failure.message
												: 'This delivery couldn’t be loaded. Try again.'}
										</p>
									{/await}
									<Form submit={() => redeliver(delivery.id)} class="flex flex-col gap-2">
										{#snippet children(pending)}
											<button
												type="submit"
												class="button button-quiet self-start py-1"
												disabled={pending}
											>
												{pending ? 'Redelivering…' : 'Redeliver'}
											</button>
										{/snippet}
									</Form>
								</div>
							{/if}
						</details>
					</li>
				{/each}
			</ul>
		{:else}
			<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
				Nothing has been delivered yet. Send a test to check the receiver.
			</p>
		{/if}
		<Pager current={data.page} more={data.deliveries.more} />
	</section>

	<section aria-labelledby="delete-hook-heading">
		<h2 id="delete-hook-heading" class="mb-4 text-xl font-semibold text-danger">Delete webhook</h2>
		<Form submit={remove} class="panel flex flex-col gap-4 border-danger">
			{#snippet children(pending)}
				<p>Deliveries stop and their log is deleted.</p>
				{#if deleting}
					<div class="flex flex-wrap gap-2">
						<button
							type="submit"
							class="button button-danger"
							disabled={pending}
							{@attach (node: HTMLElement) => node.focus()}
						>
							{pending ? 'Deleting…' : 'Delete this webhook for good'}
						</button>
						<button type="button" class="button button-quiet" onclick={() => (deleting = false)}>
							Cancel
						</button>
					</div>
				{:else}
					<button
						type="button"
						class="button button-danger self-start"
						onclick={() => (deleting = true)}
					>
						Delete webhook
					</button>
				{/if}
			{/snippet}
		</Form>
	</section>
</div>
