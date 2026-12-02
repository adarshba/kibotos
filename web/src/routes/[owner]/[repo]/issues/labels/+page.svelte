<script lang="ts">
	import { refreshAll } from '$app/navigation';
	import { api, atLeast, issuesHref } from '#lib/api.ts';
	import Field from '#lib/components/Field.svelte';
	import Form from '#lib/components/Form.svelte';
	import LabelChip from '#lib/components/LabelChip.svelte';
	import { LABEL_COLORS } from '#lib/constants.ts';
	import type { LabelRequest } from '#lib/types';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const { owner, name } = $derived(data.repo);
	const manage = $derived(Boolean(data.viewer) && atLeast(data.repo.role, 'developer'));

	const blank = (): LabelRequest => ({
		name: '',
		color: LABEL_COLORS[data.labels.length % LABEL_COLORS.length] ?? '#1d3a5c',
		description: ''
	});

	let draft: LabelRequest = $state(blank());
	let editing: ({ id: number } & LabelRequest) | undefined = $state();
	let deleting: number | undefined = $state();
	let cancelled: number | undefined = $state();

	const tidy = ({ name, color, description }: LabelRequest) => ({
		name: name.trim(),
		color: color.toLowerCase(),
		description: description?.trim() ?? ''
	});

	const create = async () => {
		await api.createLabel(owner, name, tidy(draft));
		await refreshAll();
		draft = blank();
	};

	const save = async ({ id, ...label }: { id: number } & LabelRequest) => {
		await api.updateLabel(owner, name, id, tidy(label));
		editing = undefined;
		await refreshAll();
	};

	const remove = async (id: number) => {
		await api.deleteLabel(owner, name, id);
		deleting = undefined;
		await refreshAll();
	};
</script>

<svelte:head>
	<title>Labels – {owner}/{name} – kibotos</title>
</svelte:head>

{#snippet fields(label: LabelRequest)}
	<div class="grid gap-4 sm:grid-cols-[minmax(0,1fr)_10rem]">
		<Field name="name" label="Name">
			{#snippet children(field)}
				<input {...field} bind:value={label.name} required maxlength="50" class="input" />
			{/snippet}
		</Field>
		<Field name="color" label="Colour">
			{#snippet children(field)}
				<div class="flex gap-2">
					<input
						type="color"
						bind:value={label.color}
						aria-label="Pick a colour"
						class="h-10 w-12 shrink-0 cursor-pointer rounded-md border border-line bg-canvas p-1"
					/>
					<input
						{...field}
						bind:value={label.color}
						required
						pattern={'#[0-9a-fA-F]{6}'}
						maxlength="7"
						spellcheck="false"
						class="input font-mono"
					/>
				</div>
			{/snippet}
		</Field>
	</div>
	<Field name="description" label="Description (optional)">
		{#snippet children(field)}
			<input {...field} bind:value={label.description} maxlength="200" class="input" />
		{/snippet}
	</Field>
	<p class="flex items-center gap-2 text-sm text-muted">
		Preview <LabelChip label={{ name: label.name.trim() || 'label', color: label.color }} />
	</p>
{/snippet}

<div class="flex flex-col gap-8">
	<section aria-labelledby="labels-heading">
		<h2 id="labels-heading" class="mb-4 text-xl font-semibold">
			{data.labels.length} label{data.labels.length === 1 ? '' : 's'}
		</h2>
		{#if data.labels.length}
			<ul class="divide-y divide-line rounded-md border border-line bg-surface">
				{#each data.labels as label (label.id)}
					<li class="px-4 py-3">
						{#if editing?.id === label.id}
							{@const current = editing}
							<Form submit={() => save(current)} class="flex flex-col gap-4">
								{#snippet children(pending)}
									{@render fields(current)}
									<div class="flex gap-2">
										<button
											type="submit"
											class="button py-1"
											disabled={pending || !current.name.trim()}
										>
											{pending ? 'Saving…' : 'Save'}
										</button>
										<button
											type="button"
											class="button button-quiet py-1"
											onclick={() => (editing = undefined)}
										>
											Cancel
										</button>
									</div>
								{/snippet}
							</Form>
						{:else}
							<div class="flex flex-col gap-2 sm:flex-row sm:items-center">
								<div class="min-w-0 flex-1">
									<LabelChip {label} href={issuesHref(owner, name, { label: label.name })} />
									{#if label.description}
										<p class="mt-1 text-sm break-words text-muted">{label.description}</p>
									{/if}
								</div>
								<a
									href={issuesHref(owner, name, { label: label.name })}
									class="shrink-0 rounded-sm text-sm text-muted hover:text-ink hover:underline"
								>
									{label.open_issues} open issue{label.open_issues === 1 ? '' : 's'}
								</a>
								{#if manage}
									<div class="flex shrink-0 gap-2">
										<button
											type="button"
											class="button button-quiet py-1 text-sm"
											onclick={() => {
												deleting = undefined;
												editing = {
													id: label.id,
													name: label.name,
													color: label.color,
													description: label.description
												};
											}}
										>
											Edit<span class="sr-only"> {label.name}</span>
										</button>
										<button
											type="button"
											class="button button-quiet py-1 text-sm text-danger"
											{@attach (node: HTMLElement) => {
												if (cancelled !== label.id) return;
												cancelled = undefined;
												node.focus();
											}}
											onclick={() => (deleting = label.id)}
										>
											Delete<span class="sr-only"> {label.name}</span>
										</button>
									</div>
								{/if}
							</div>
							{#if deleting === label.id}
								<Form
									submit={() => remove(label.id)}
									class="mt-3 flex flex-wrap items-center gap-3 border-t border-line pt-3"
								>
									{#snippet children(pending)}
										<p class="text-sm">
											Delete {label.name}? It comes off every issue that has it.
										</p>
										<button
											type="submit"
											class="button button-danger py-1"
											disabled={pending}
											{@attach (node: HTMLElement) => node.focus()}
										>
											Delete label
										</button>
										<button
											type="button"
											class="button button-quiet py-1"
											onclick={() => ([cancelled, deleting] = [deleting, undefined])}
										>
											Cancel
										</button>
									{/snippet}
								</Form>
							{/if}
						{/if}
					</li>
				{/each}
			</ul>
		{:else}
			<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
				This repository has no labels yet.
			</p>
		{/if}
	</section>

	{#if manage}
		<section aria-labelledby="new-label-heading">
			<h2 id="new-label-heading" class="mb-4 text-xl font-semibold">New label</h2>
			<Form submit={create} class="panel flex flex-col gap-4">
				{#snippet children(pending)}
					{@render fields(draft)}
					<button type="submit" class="button self-start" disabled={pending || !draft.name.trim()}>
						{pending ? 'Creating…' : 'Create label'}
					</button>
				{/snippet}
			</Form>
		</section>
	{/if}
</div>
