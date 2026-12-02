<script lang="ts">
	import { refreshAll } from '$app/navigation';
	import { api } from '#lib/api.ts';
	import Field from '#lib/components/Field.svelte';
	import Form from '#lib/components/Form.svelte';
	import { relativeTime } from '#lib/format.ts';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const repo = $derived(data.repo);

	let key = $state('');
	let title = $state('');
	let write = $state(false);
	let removing: number | undefined = $state();
	let cancelled: number | undefined = $state();

	const add = async () => {
		await api.addDeployKey(repo.owner, repo.name, {
			title: title.trim(),
			key: key.trim(),
			read_only: !write
		});
		key = '';
		title = '';
		write = false;
		await refreshAll();
	};

	const remove = async (id: number) => {
		await api.removeDeployKey(repo.owner, repo.name, id);
		removing = undefined;
		await refreshAll();
	};
</script>

<svelte:head>
	<title>Deploy keys – {repo.owner}/{repo.name} – kibotos</title>
</svelte:head>

<div class="flex max-w-2xl flex-col gap-10">
	<section aria-labelledby="add-heading">
		<h2 id="add-heading" class="mb-1 text-xl font-semibold">Deploy keys</h2>
		<p class="mb-4 text-muted">
			A deploy key lets a machine, such as a build server, clone {repo.owner}/{repo.name} over SSH without
			a user account. It reaches this repository only, and never works over HTTP or the API.
		</p>
		<Form submit={add} class="panel flex flex-col gap-5">
			{#snippet children(pending)}
				<Field name="title" label="Title" hint="What uses it, like “staging deploy”.">
					{#snippet children(field)}
						<input {...field} bind:value={title} required maxlength="100" class="input" />
					{/snippet}
				</Field>
				<Field
					name="key"
					label="Public key"
					hint="Paste the contents of a .pub file. A key can’t also be someone’s SSH key."
				>
					{#snippet children(field)}
						<textarea
							{...field}
							bind:value={key}
							required
							rows="4"
							spellcheck="false"
							placeholder="ssh-ed25519 AAAA… deploy@build"
							class="input font-mono text-sm break-all"></textarea>
					{/snippet}
				</Field>
				<div class="flex flex-col gap-1">
					<label class="flex items-center gap-2">
						<input type="checkbox" bind:checked={write} aria-describedby="write-hint" />
						Allow pushes
					</label>
					<p id="write-hint" class="pl-6 text-sm text-muted">
						Pushes follow branch permissions with no exemptions. Leave this off for keys that only
						clone.
					</p>
				</div>
				<button type="submit" class="button self-start" disabled={pending}>
					{pending ? 'Adding…' : 'Add deploy key'}
				</button>
			{/snippet}
		</Form>
	</section>

	<section aria-labelledby="list-heading">
		<h2 id="list-heading" class="mb-4 text-xl font-semibold">Keys on this repository</h2>
		{#if data.keys.length}
			<ul class="divide-y divide-line rounded-md border border-line bg-surface">
				{#each data.keys as deployKey (deployKey.id)}
					<li class="flex flex-col gap-3 px-4 py-4 sm:flex-row sm:items-start sm:justify-between">
						<div class="min-w-0">
							<p class="font-semibold break-words">
								{deployKey.title}
								<span class="badge ml-1">{deployKey.algorithm}</span>
								<span class={['badge ml-1', !deployKey.read_only && 'border-accent text-text']}>
									{deployKey.read_only ? 'Read-only' : 'Read and write'}
								</span>
							</p>
							<p class="mt-1 font-mono text-sm break-all">{deployKey.fingerprint}</p>
							<p class="mt-1 text-sm text-muted">
								Added <time datetime={deployKey.created_at}>
									{relativeTime(deployKey.created_at)}
								</time>
								·
								{#if deployKey.last_used_at}
									last used
									<time datetime={deployKey.last_used_at}>
										{relativeTime(deployKey.last_used_at)}
									</time>
								{:else}
									never used
								{/if}
							</p>
						</div>
						<Form
							submit={() => remove(deployKey.id)}
							class="flex shrink-0 flex-col items-start gap-2 sm:items-end"
						>
							{#snippet children(pending)}
								{#if removing === deployKey.id}
									<div class="flex gap-2">
										<button
											type="submit"
											class="button button-danger py-1"
											disabled={pending}
											{@attach (node: HTMLElement) => node.focus()}
										>
											Delete {deployKey.title}
										</button>
										<button
											type="button"
											class="button button-quiet py-1"
											onclick={() => ([cancelled, removing] = [removing, undefined])}
										>
											Cancel
										</button>
									</div>
								{:else}
									<button
										type="button"
										class="button button-quiet py-1"
										{@attach (node: HTMLElement) => {
											if (cancelled !== deployKey.id) return;
											cancelled = undefined;
											node.focus();
										}}
										onclick={() => (removing = deployKey.id)}
									>
										Delete<span class="sr-only"> {deployKey.title}</span>
									</button>
								{/if}
							{/snippet}
						</Form>
					</li>
				{/each}
			</ul>
		{:else}
			<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
				This repository has no deploy keys.
			</p>
		{/if}
	</section>
</div>
