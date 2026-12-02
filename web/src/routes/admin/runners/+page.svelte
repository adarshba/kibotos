<script lang="ts">
	import { refreshAll } from '$app/navigation';
	import { page } from '$app/state';
	import { api } from '#lib/api.ts';
	import CopyButton from '#lib/components/CopyButton.svelte';
	import Field from '#lib/components/Field.svelte';
	import Form from '#lib/components/Form.svelte';
	import { relativeTime } from '#lib/format.ts';
	import type { CreatedRunner } from '#lib/types';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	let name = $state('');
	let created: CreatedRunner | undefined = $state();
	let deleting: number | undefined = $state();
	let cancelled: number | undefined = $state();

	const create = async () => {
		created = undefined;
		created = await api.createRunner({ name: name.trim() });
		name = '';
		await refreshAll();
	};

	const remove = async (id: number) => {
		await api.deleteRunner(id);
		if (created?.runner.id === id) created = undefined;
		deleting = undefined;
		await refreshAll();
	};
</script>

<svelte:head>
	<title>Runners – kibotos</title>
</svelte:head>

<div class="flex flex-col gap-10">
	<section aria-labelledby="create-heading">
		<h2 id="create-heading" class="mb-1 text-2xl font-bold">Runners</h2>
		<p class="mb-4 text-muted">
			A runner claims queued CI jobs and runs them in containers. It authenticates with a runner
			token, which can only claim jobs and report on them.
		</p>

		{#if created}
			{@const env = `KIBOTOS_SERVER_URL=${page.url.origin}\nKIBOTOS_RUNNER_TOKEN=${created.token}`}
			<div class="mb-6 rounded-md border border-ok bg-surface p-4 sm:p-6" role="status">
				<h3 class="font-sans font-semibold text-ok">Runner “{created.runner.name}” created</h3>
				<p class="mt-1 mb-3 text-sm">Copy its token now. You won’t be able to see it again.</p>
				<div class="flex items-stretch overflow-hidden rounded-md border border-line">
					<input
						readonly
						value={created.token}
						aria-label="New runner token"
						class="min-w-0 flex-1 bg-band px-3 py-2 font-mono text-sm"
						onfocus={(event) => event.currentTarget.select()}
					/>
					<CopyButton text={created.token} label="new runner token" class="border-l" />
				</div>
				<p class="mt-4 mb-1 text-sm">Start <code class="font-mono">kibotos-runner</code> with:</p>
				<div class="flex items-start overflow-hidden rounded-md border border-line">
					<pre
						class="min-w-0 flex-1 overflow-x-auto bg-band px-3 py-2 font-mono text-sm">{env}</pre>
					<CopyButton text={env} label="runner environment" class="self-stretch border-l" />
				</div>
			</div>
		{/if}

		<Form submit={create} class="panel flex flex-col gap-4">
			{#snippet children(pending)}
				<Field
					name="name"
					label="Name"
					hint="Lowercase letters, digits, dots, dashes and underscores, like “build-1”."
				>
					{#snippet children(field)}
						<input
							{...field}
							bind:value={name}
							required
							maxlength="63"
							pattern="[a-z0-9][a-z0-9._\-]*"
							autocomplete="off"
							autocapitalize="none"
							spellcheck="false"
							class="input"
						/>
					{/snippet}
				</Field>
				<button type="submit" class="button self-start" disabled={pending || !name.trim()}>
					{pending ? 'Creating…' : 'Create runner'}
				</button>
			{/snippet}
		</Form>
	</section>

	<section aria-labelledby="list-heading">
		<h3 id="list-heading" class="mb-4 text-xl font-semibold">Registered runners</h3>
		{#if data.runners.length}
			<ul class="divide-y divide-line rounded-md border border-line bg-surface">
				{#each data.runners as runner (runner.id)}
					<li class="flex flex-col gap-3 px-4 py-4 sm:flex-row sm:items-start sm:justify-between">
						<div class="min-w-0">
							<p class="flex flex-wrap items-center gap-2 font-semibold break-all">
								{runner.name}
								{#if runner.running}
									<span class="badge">
										{runner.running} job{runner.running === 1 ? '' : 's'} running
									</span>
								{/if}
							</p>
							<p class="mt-1 text-sm text-muted">
								Created <time datetime={runner.created_at}>{relativeTime(runner.created_at)}</time>
								{#if runner.created_by}by {runner.created_by}{/if}
								·
								{#if runner.last_seen_at}
									last seen
									<time datetime={runner.last_seen_at}>{relativeTime(runner.last_seen_at)}</time>
								{:else}
									never connected
								{/if}
							</p>
						</div>
						<Form
							submit={() => remove(runner.id)}
							class="flex shrink-0 flex-col items-start gap-2 sm:items-end"
						>
							{#snippet children(pending)}
								{#if deleting === runner.id}
									<p class="text-sm text-muted">Its running jobs lose their lease.</p>
									<div class="flex gap-2">
										<button
											type="submit"
											class="button button-danger py-1"
											disabled={pending}
											{@attach (node: HTMLElement) => node.focus()}
										>
											Delete {runner.name}
										</button>
										<button
											type="button"
											class="button button-quiet py-1"
											onclick={() => ([cancelled, deleting] = [deleting, undefined])}
										>
											Cancel
										</button>
									</div>
								{:else}
									<button
										type="button"
										class="button button-quiet py-1"
										{@attach (node: HTMLElement) => {
											if (cancelled !== runner.id) return;
											cancelled = undefined;
											node.focus();
										}}
										onclick={() => (deleting = runner.id)}
									>
										Delete<span class="sr-only"> {runner.name}</span>
									</button>
								{/if}
							{/snippet}
						</Form>
					</li>
				{/each}
			</ul>
		{:else}
			<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
				No runners yet. Pipelines stay queued until one connects.
			</p>
		{/if}
	</section>
</div>
