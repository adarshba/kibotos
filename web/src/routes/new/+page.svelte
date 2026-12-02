<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { api, ApiError } from '#lib/api.ts';
	import Field from '#lib/components/Field.svelte';
	import Form from '#lib/components/Form.svelte';
	import VisibilityField from '#lib/components/VisibilityField.svelte';
	import type { Visibility } from '#lib/types';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	let owner = $derived(data.owner);
	let name = $state('');
	let description = $state('');
	let visibility: Visibility = $state('private');

	const submit = async () => {
		const chosen = owner;
		const repo = await api
			.createRepo({
				name: name.trim(),
				description: description.trim() || undefined,
				visibility,
				owner: chosen === data.viewer.username ? undefined : chosen
			})
			.catch((caught: unknown) => {
				if (
					caught instanceof ApiError &&
					caught.code === 'repo_exists' &&
					chosen !== data.viewer.username
				) {
					throw new ApiError(
						caught.status,
						caught.code,
						`${chosen} already has a repository with that name.`,
						'name'
					);
				}
				throw caught;
			});
		await goto(resolve('/[owner]/[repo]', { owner: repo.owner, repo: repo.name }));
	};
</script>

<svelte:head>
	<title>New repository – kibotos</title>
</svelte:head>

<div class="mx-auto max-w-2xl px-4 py-8 sm:px-6">
	<h1 class="mb-6 text-3xl font-bold">New repository</h1>
	<Form {submit} class="panel flex flex-col gap-5">
		{#snippet children(pending)}
			<Field
				name="name"
				label="Name"
				hint="Lowercase letters, digits, dots, dashes and underscores. The URL will be {owner}/{name.trim() ||
					'name'}."
			>
				{#snippet children(field)}
					<div class="flex items-stretch">
						{#if data.owners.length > 1}
							<select
								bind:value={owner}
								aria-label="Owner"
								class="max-w-[45%] rounded-l-md border border-r-0 border-line bg-band px-2 text-text"
							>
								{#each data.owners as candidate (candidate)}
									<option value={candidate}>{candidate}/</option>
								{/each}
							</select>
						{:else}
							<span
								class="flex items-center rounded-l-md border border-r-0 border-line bg-band px-3 text-muted"
							>
								{owner}/
							</span>
						{/if}
						<input
							{...field}
							bind:value={name}
							autocomplete="off"
							autocapitalize="none"
							spellcheck="false"
							required
							maxlength="63"
							pattern="[a-z0-9][a-z0-9._\-]*"
							class="input rounded-l-none"
						/>
					</div>
				{/snippet}
			</Field>
			<Field name="description" label="Description (optional)">
				{#snippet children(field)}
					<textarea {...field} bind:value={description} rows="3" maxlength="500" class="input"
					></textarea>
				{/snippet}
			</Field>
			<VisibilityField bind:value={visibility} />
			<button type="submit" class="button self-start" disabled={pending}>
				{pending ? 'Creating…' : 'Create repository'}
			</button>
		{/snippet}
	</Form>
</div>
