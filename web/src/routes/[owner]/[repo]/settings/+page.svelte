<script lang="ts">
	import { goto, refreshAll } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { api, atLeast } from '#lib/api.ts';
	import Field from '#lib/components/Field.svelte';
	import Form from '#lib/components/Form.svelte';
	import VisibilityField from '#lib/components/VisibilityField.svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const repo = $derived(data.repo);

	let description = $derived(data.repo.description);
	let visibility = $derived(data.repo.visibility);
	let saved = $state(false);
	let confirmation = $state('');

	const save = async () => {
		saved = false;
		await api.updateRepo(repo.owner, repo.name, { description: description.trim(), visibility });
		await refreshAll();
		saved = true;
	};

	const remove = async () => {
		await api.deleteRepo(repo.owner, repo.name);
		await goto(resolve('/'), { invalidateAll: true });
	};
</script>

<svelte:head>
	<title>Settings – {repo.owner}/{repo.name} – kibotos</title>
</svelte:head>

<div class="flex max-w-2xl flex-col gap-10">
	<section aria-labelledby="general-heading">
		<h2 id="general-heading" class="mb-4 text-xl font-semibold">General</h2>
		<Form submit={save} class="panel flex flex-col gap-4">
			{#snippet children(pending)}
				<Field name="description" label="Description">
					{#snippet children(field)}
						<textarea {...field} bind:value={description} rows="3" maxlength="500" class="input"
						></textarea>
					{/snippet}
				</Field>
				<VisibilityField bind:value={visibility} />
				<div class="flex flex-wrap items-center gap-4">
					<button type="submit" class="button" disabled={pending}>
						{pending ? 'Saving…' : 'Save changes'}
					</button>
					<p role="status" class="text-sm text-ok">{saved ? 'Changes saved.' : ''}</p>
				</div>
			{/snippet}
		</Form>
	</section>

	{#if atLeast(repo.role, 'owner')}
		<section aria-labelledby="delete-heading">
			<h2 id="delete-heading" class="mb-4 text-xl font-semibold text-danger">Delete repository</h2>
			<Form submit={remove} class="panel flex flex-col gap-4 border-danger">
				{#snippet children(pending)}
					<p>
						This deletes <strong>{repo.owner}/{repo.name}</strong> and all of its git data. It can’t be
						undone.
					</p>
					<Field name="confirmation" label="Type {repo.name} to confirm">
						{#snippet children(field)}
							<input
								{...field}
								bind:value={confirmation}
								autocomplete="off"
								autocapitalize="none"
								spellcheck="false"
								class="input"
							/>
						{/snippet}
					</Field>
					<button
						type="submit"
						class="button button-danger self-start"
						disabled={pending || confirmation !== repo.name}
					>
						{pending ? 'Deleting…' : 'Delete this repository'}
					</button>
				{/snippet}
			</Form>
		</section>
	{/if}
</div>
