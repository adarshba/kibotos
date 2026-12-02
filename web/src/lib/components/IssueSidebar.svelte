<script lang="ts">
	import { refreshAll } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { api, ApiError, issuesHref } from '#lib/api.ts';
	import LabelChip from '#lib/components/LabelChip.svelte';
	import type { Issue, IssueUpdateRequest, Label, Member, Milestone } from '#lib/types';

	let {
		owner,
		repo,
		issue,
		labels,
		members,
		milestones
	}: {
		owner: string;
		repo: string;
		issue: Issue;
		labels: Label[];
		members: Member[];
		milestones: Milestone[];
	} = $props();

	let pending = $state(false);
	let failure = $state('');

	const labelIds = $derived(issue.labels.map(({ id }) => id));
	const people = $derived([
		...new Set([...members.map(({ username }) => username), ...issue.assignees])
	]);
	const choosable = $derived(
		issue.milestone && !milestones.some(({ id }) => id === issue.milestone?.id)
			? [issue.milestone, ...milestones]
			: milestones
	);

	const update = async (change: IssueUpdateRequest) => {
		pending = true;
		failure = '';
		try {
			await api.updateIssue(owner, repo, issue.number, change);
			await refreshAll();
		} catch (caught) {
			failure = caught instanceof ApiError ? caught.message : 'Saving failed. Try again.';
			await refreshAll();
			if (!(caught instanceof ApiError)) throw caught;
		} finally {
			pending = false;
		}
	};

	const toggle = <T,>(set: T[], value: T, on: boolean) =>
		on ? [...set, value] : set.filter((item) => item !== value);

	const heading = 'mb-2 font-sans text-sm font-semibold text-muted';
	const picker =
		'mt-2 flex max-h-64 flex-col gap-1 overflow-y-auto rounded-md border border-line bg-surface p-2 disabled:opacity-60';
	const edit =
		'cursor-pointer list-none rounded-sm text-sm text-ink hover:underline [&::-webkit-details-marker]:hidden';
</script>

<aside class="flex flex-col gap-6 text-sm" aria-label="Issue details" aria-busy={pending}>
	{#if failure}
		<p class="font-semibold text-danger" role="alert">{failure}</p>
	{/if}

	<section aria-labelledby="labels-heading">
		<h2 id="labels-heading" class={heading}>Labels</h2>
		{#if issue.labels.length}
			<ul class="flex flex-wrap gap-1">
				{#each issue.labels as label (label.id)}
					<li><LabelChip {label} href={issuesHref(owner, repo, { label: label.name })} /></li>
				{/each}
			</ul>
		{:else}
			<p class="text-muted">None yet</p>
		{/if}
		{#if issue.can.triage}
			<details class="mt-2">
				<summary class={edit}>Edit labels</summary>
				{#if labels.length}
					<fieldset class={picker} disabled={pending}>
						<legend class="sr-only">Labels</legend>
						{#each labels as label (label.id)}
							<label class="flex items-center gap-2">
								<input
									type="checkbox"
									checked={labelIds.includes(label.id)}
									onchange={(event) =>
										update({ labels: toggle(labelIds, label.id, event.currentTarget.checked) })}
								/>
								<LabelChip {label} />
							</label>
						{/each}
					</fieldset>
				{:else}
					<p class="mt-2 text-muted">
						This repository has no labels.
						<a
							href={resolve('/[owner]/[repo]/issues/labels', { owner, repo })}
							class="text-ink underline underline-offset-2"
						>
							Create one
						</a>
					</p>
				{/if}
			</details>
		{/if}
	</section>

	<section aria-labelledby="assignees-heading">
		<h2 id="assignees-heading" class={heading}>Assignees</h2>
		{#if issue.assignees.length}
			<ul class="flex flex-col gap-1">
				{#each issue.assignees as assignee (assignee)}
					<li>
						<a
							href={resolve('/[owner]', { owner: assignee })}
							class="rounded-sm font-semibold text-ink hover:underline"
						>
							{assignee}
						</a>
					</li>
				{/each}
			</ul>
		{:else}
			<p class="text-muted">No one</p>
		{/if}
		{#if issue.can.triage}
			<details class="mt-2">
				<summary class={edit}>Edit assignees</summary>
				<fieldset class={picker} disabled={pending}>
					<legend class="sr-only">Assignees</legend>
					{#each people as person (person)}
						<label class="flex items-center gap-2">
							<input
								type="checkbox"
								checked={issue.assignees.includes(person)}
								onchange={(event) =>
									update({
										assignees: toggle(issue.assignees, person, event.currentTarget.checked)
									})}
							/>
							{person}
						</label>
					{/each}
				</fieldset>
			</details>
		{/if}
	</section>

	<section aria-labelledby="milestone-heading">
		<h2 id="milestone-heading" class={heading}>Milestone</h2>
		{#if issue.can.triage}
			<select
				class="input py-1.5 text-sm"
				aria-labelledby="milestone-heading"
				disabled={pending}
				value={issue.milestone?.id ?? ''}
				onchange={(event) =>
					update({
						milestone: event.currentTarget.value ? Number(event.currentTarget.value) : null
					})}
			>
				<option value="">No milestone</option>
				{#each choosable as milestone (milestone.id)}
					<option value={milestone.id}>{milestone.title}</option>
				{/each}
			</select>
		{:else if issue.milestone}
			<a
				href={issuesHref(owner, repo, { milestone: issue.milestone.title, state: 'all' })}
				class="rounded-sm font-semibold text-ink hover:underline"
			>
				{issue.milestone.title}
			</a>
		{:else}
			<p class="text-muted">No milestone</p>
		{/if}
	</section>
</aside>
