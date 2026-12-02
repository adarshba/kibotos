<script lang="ts">
	import { refreshAll } from '$app/navigation';
	import { api } from '#lib/api.ts';
	import Field from '#lib/components/Field.svelte';
	import Form from '#lib/components/Form.svelte';
	import { relativeTime } from '#lib/format.ts';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	let key = $state('');
	let title = $state('');
	let removing: number | undefined = $state();
	let cancelled: number | undefined = $state();

	const add = async () => {
		await api.addKey({ key: key.trim(), title: title.trim() || undefined });
		key = '';
		title = '';
		await refreshAll();
	};

	const remove = async (id: number) => {
		await api.removeKey(id);
		removing = undefined;
		await refreshAll();
	};
</script>

<svelte:head>
	<title>SSH keys – kibotos</title>
</svelte:head>

<section aria-labelledby="add-heading">
	<h2 id="add-heading" class="mb-1 text-xl font-semibold">SSH keys</h2>
	<p class="mb-4 text-muted">
		Git over SSH signs you in with one of these keys. Each key can belong to one account only.
	</p>
	<Form submit={add} class="panel flex flex-col gap-5">
		{#snippet children(pending)}
			<Field
				name="key"
				label="Public key"
				hint="Paste the contents of a .pub file, such as ~/.ssh/id_ed25519.pub."
			>
				{#snippet children(field)}
					<textarea
						{...field}
						bind:value={key}
						required
						rows="4"
						spellcheck="false"
						placeholder="ssh-ed25519 AAAA… you@laptop"
						class="input font-mono text-sm break-all"></textarea>
				{/snippet}
			</Field>
			<Field name="title" label="Title (optional)" hint="Defaults to the key’s comment.">
				{#snippet children(field)}
					<input {...field} bind:value={title} maxlength="100" class="input" />
				{/snippet}
			</Field>
			<button type="submit" class="button self-start" disabled={pending}>
				{pending ? 'Adding…' : 'Add key'}
			</button>
		{/snippet}
	</Form>
</section>

<section aria-labelledby="list-heading">
	<h2 id="list-heading" class="mb-4 text-xl font-semibold">Your keys</h2>
	{#if data.keys.length}
		<ul class="divide-y divide-line rounded-md border border-line bg-surface">
			{#each data.keys as sshKey (sshKey.id)}
				<li class="flex flex-col gap-3 px-4 py-4 sm:flex-row sm:items-start sm:justify-between">
					<div class="min-w-0">
						<p class="font-semibold break-words">
							{sshKey.title}
							<span class="badge ml-1">{sshKey.algorithm}</span>
						</p>
						<p class="mt-1 font-mono text-sm break-all">{sshKey.fingerprint}</p>
						<p class="mt-1 text-sm text-muted">
							Added <time datetime={sshKey.created_at}>{relativeTime(sshKey.created_at)}</time>
							·
							{#if sshKey.last_used_at}
								last used
								<time datetime={sshKey.last_used_at}>{relativeTime(sshKey.last_used_at)}</time>
							{:else}
								never used
							{/if}
						</p>
					</div>
					<Form
						submit={() => remove(sshKey.id)}
						class="flex shrink-0 flex-col items-start gap-2 sm:items-end"
					>
						{#snippet children(pending)}
							{#if removing === sshKey.id}
								<div class="flex gap-2">
									<button
										type="submit"
										class="button button-danger py-1"
										disabled={pending}
										{@attach (node: HTMLElement) => node.focus()}
									>
										Delete {sshKey.title}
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
										if (cancelled !== sshKey.id) return;
										cancelled = undefined;
										node.focus();
									}}
									onclick={() => (removing = sshKey.id)}
								>
									Delete<span class="sr-only"> {sshKey.title}</span>
								</button>
							{/if}
						{/snippet}
					</Form>
				</li>
			{/each}
		</ul>
	{:else}
		<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
			You have no SSH keys.
		</p>
	{/if}
</section>
