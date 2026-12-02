<script lang="ts">
	import { goto } from '$app/navigation';
	import { api, issueHref } from '#lib/api.ts';
	import Field from '#lib/components/Field.svelte';
	import Form from '#lib/components/Form.svelte';
	import LabelChip from '#lib/components/LabelChip.svelte';
	import MarkdownEditor from '#lib/components/MarkdownEditor.svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const { owner, name } = $derived(data.repo);

	let title = $state('');
	let body = $state('');
	let labels: number[] = $state([]);
	let assignees: string[] = $state([]);
	let milestone = $state('');

	const picker =
		'flex max-h-64 flex-col gap-1 overflow-y-auto rounded-md border border-line bg-surface p-2';

	const create = async () => {
		const issue = await api.createIssue(owner, name, {
			title: title.trim(),
			...(body.trim() && { body }),
			...(data.triage && {
				labels,
				assignees,
				...(milestone && { milestone: Number(milestone) })
			})
		});
		await goto(issueHref(owner, name, issue.number), { invalidateAll: true });
	};
</script>

<svelte:head>
	<title>New issue – {owner}/{name} – kibotos</title>
</svelte:head>

<h2 class="mb-4 text-xl font-semibold">New issue</h2>

<Form submit={create} class="grid gap-6 lg:grid-cols-[minmax(0,1fr)_16rem]">
	{#snippet children(pending)}
		<div class="panel flex min-w-0 flex-col gap-4">
			<Field name="title" label="Title">
				{#snippet children(field)}
					<input {...field} bind:value={title} required maxlength="255" class="input" />
				{/snippet}
			</Field>
			<Field name="body" label="Description (optional)">
				{#snippet children(field)}
					<MarkdownEditor {field} bind:value={body} {owner} repo={name} rows={10} />
				{/snippet}
			</Field>
			<button type="submit" class="button self-start" disabled={pending || !title.trim()}>
				{pending ? 'Opening…' : 'Open issue'}
			</button>
		</div>

		{#if data.triage}
			<div class="flex flex-col gap-6 text-sm">
				<fieldset class="flex flex-col gap-1">
					<legend class="mb-1 font-semibold">Labels</legend>
					{#if data.labels.length}
						<div class={picker}>
							{#each data.labels as label (label.id)}
								<label class="flex items-center gap-2">
									<input type="checkbox" bind:group={labels} value={label.id} />
									<LabelChip {label} />
								</label>
							{/each}
						</div>
					{:else}
						<p class="text-muted">This repository has no labels yet.</p>
					{/if}
				</fieldset>
				<fieldset class="flex flex-col gap-1">
					<legend class="mb-1 font-semibold">Assignees</legend>
					<div class={picker}>
						{#each data.members as member (member.username)}
							<label class="flex items-center gap-2">
								<input type="checkbox" bind:group={assignees} value={member.username} />
								{member.username}
							</label>
						{/each}
					</div>
				</fieldset>
				<Field name="milestone" label="Milestone">
					{#snippet children(field)}
						<select {...field} bind:value={milestone} class="input py-1.5 text-sm">
							<option value="">No milestone</option>
							{#each data.milestones as option (option.id)}
								<option value={String(option.id)}>{option.title}</option>
							{/each}
						</select>
					{/snippet}
				</Field>
			</div>
		{/if}
	{/snippet}
</Form>
