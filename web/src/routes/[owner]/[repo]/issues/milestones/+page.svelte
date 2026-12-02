<script lang="ts">
	import { refreshAll } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { api, atLeast, issuesHref } from '#lib/api.ts';
	import Field from '#lib/components/Field.svelte';
	import Form from '#lib/components/Form.svelte';
	import { calendarDate } from '#lib/format.ts';
	import type { Milestone, MilestoneState } from '#lib/types';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	type Draft = { title: string; description: string; due_on: string };

	const { owner, name } = $derived(data.repo);
	const manage = $derived(Boolean(data.viewer) && atLeast(data.repo.role, 'developer'));
	const path = $derived(resolve('/[owner]/[repo]/issues/milestones', { owner, repo: name }));

	const states = [
		{ state: 'open', label: 'Open' },
		{ state: 'closed', label: 'Closed' },
		{ state: 'all', label: 'All' }
	] as const satisfies readonly { state: MilestoneState | 'all'; label: string }[];

	let draft: Draft = $state({ title: '', description: '', due_on: '' });
	let editing: ({ id: number } & Draft) | undefined = $state();
	let deleting: number | undefined = $state();
	let cancelled: number | undefined = $state();

	const tidy = ({ title, description, due_on }: Draft) => ({
		title: title.trim(),
		description: description.trim(),
		due_on: due_on || null
	});

	const create = async () => {
		await api.createMilestone(owner, name, tidy(draft));
		draft = { title: '', description: '', due_on: '' };
		await refreshAll();
	};

	const save = async ({ id, ...milestone }: { id: number } & Draft) => {
		await api.updateMilestone(owner, name, id, tidy(milestone));
		editing = undefined;
		await refreshAll();
	};

	const flip = async (milestone: Milestone) => {
		await api.updateMilestone(owner, name, milestone.id, {
			state: milestone.state === 'open' ? 'closed' : 'open'
		});
		await refreshAll();
	};

	const remove = async (id: number) => {
		await api.deleteMilestone(owner, name, id);
		deleting = undefined;
		await refreshAll();
	};

	const overdue = (milestone: Milestone) =>
		milestone.state === 'open' &&
		milestone.due_on !== null &&
		milestone.due_on < new Date().toISOString().slice(0, 10);
</script>

<svelte:head>
	<title>Milestones – {owner}/{name} – kibotos</title>
</svelte:head>

{#snippet fields(milestone: Draft)}
	<div class="grid gap-4 sm:grid-cols-[minmax(0,1fr)_12rem]">
		<Field name="title" label="Title">
			{#snippet children(field)}
				<input {...field} bind:value={milestone.title} required maxlength="255" class="input" />
			{/snippet}
		</Field>
		<Field name="due_on" label="Due date (optional)">
			{#snippet children(field)}
				<input {...field} type="date" bind:value={milestone.due_on} class="input" />
			{/snippet}
		</Field>
	</div>
	<Field name="description" label="Description (optional)">
		{#snippet children(field)}
			<textarea
				{...field}
				bind:value={milestone.description}
				rows="2"
				maxlength="1000"
				class="input"></textarea>
		{/snippet}
	</Field>
{/snippet}

<div class="flex flex-col gap-8">
	<section aria-labelledby="milestones-heading">
		<div class="mb-4 flex flex-wrap items-center justify-between gap-3">
			<h2 id="milestones-heading" class="text-xl font-semibold">Milestones</h2>
			<nav
				aria-label="Milestone state"
				class="flex overflow-hidden rounded-md border border-line bg-surface"
			>
				{#each states as option (option.state)}
					<a
						href={option.state === 'open'
							? path
							: resolve(`/[owner]/[repo]/issues/milestones?state=${option.state}`, {
									owner,
									repo: name
								})}
						aria-current={data.state === option.state ? 'page' : undefined}
						class="border-line px-3 py-1.5 text-sm text-muted not-first:border-l hover:bg-band hover:text-ink aria-[current=page]:bg-ink aria-[current=page]:font-semibold aria-[current=page]:text-surface"
					>
						{option.label}
					</a>
				{/each}
			</nav>
		</div>

		{#if data.milestones.length}
			<ul class="divide-y divide-line rounded-md border border-line bg-surface">
				{#each data.milestones as milestone (milestone.id)}
					{@const total = milestone.open_issues + milestone.closed_issues}
					<li class="px-4 py-4">
						{#if editing?.id === milestone.id}
							{@const current = editing}
							<Form submit={() => save(current)} class="flex flex-col gap-4">
								{#snippet children(pending)}
									{@render fields(current)}
									<div class="flex gap-2">
										<button
											type="submit"
											class="button py-1"
											disabled={pending || !current.title.trim()}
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
							<div class="flex flex-col gap-3 md:flex-row md:items-start">
								<div class="min-w-0 flex-1">
									<p class="flex flex-wrap items-center gap-2">
										<a
											href={issuesHref(owner, name, { milestone: milestone.title, state: 'all' })}
											class="rounded-sm font-display text-lg font-semibold break-words text-ink hover:underline"
										>
											{milestone.title}
										</a>
										{#if milestone.state === 'closed'}
											<span class="badge">Closed</span>
										{/if}
									</p>
									<p
										class={[
											'text-sm',
											overdue(milestone) ? 'font-semibold text-danger' : 'text-muted'
										]}
									>
										{#if milestone.due_on}
											{overdue(milestone) ? 'Overdue since' : 'Due'}
											<time datetime={milestone.due_on}>{calendarDate(milestone.due_on)}</time>
										{:else}
											No due date
										{/if}
									</p>
									{#if milestone.description}
										<p class="mt-1 break-words whitespace-pre-line">{milestone.description}</p>
									{/if}
								</div>
								<div class="flex w-full shrink-0 flex-col gap-2 md:w-64">
									<div
										role="progressbar"
										aria-label="{milestone.title} progress"
										aria-valuemin={0}
										aria-valuemax={total}
										aria-valuenow={milestone.closed_issues}
										class="h-2 overflow-hidden rounded-full bg-band"
									>
										<div
											class="h-full bg-ok"
											style:width="{total ? (milestone.closed_issues / total) * 100 : 0}%"
										></div>
									</div>
									<p class="flex gap-3 text-sm text-muted">
										<a
											href={issuesHref(owner, name, { milestone: milestone.title })}
											class="rounded-sm hover:text-ink hover:underline"
										>
											{milestone.open_issues} open
										</a>
										<a
											href={issuesHref(owner, name, {
												milestone: milestone.title,
												state: 'closed'
											})}
											class="rounded-sm hover:text-ink hover:underline"
										>
											{milestone.closed_issues} closed
										</a>
									</p>
									{#if manage}
										<div class="flex flex-wrap gap-2">
											<button
												type="button"
												class="button button-quiet py-1 text-sm"
												onclick={() => {
													deleting = undefined;
													editing = {
														id: milestone.id,
														title: milestone.title,
														description: milestone.description,
														due_on: milestone.due_on ?? ''
													};
												}}
											>
												Edit<span class="sr-only"> {milestone.title}</span>
											</button>
											<Form submit={() => flip(milestone)}>
												{#snippet children(pending)}
													<button
														type="submit"
														class="button button-quiet py-1 text-sm"
														disabled={pending}
													>
														{milestone.state === 'open' ? 'Close' : 'Reopen'}<span class="sr-only">
															{milestone.title}
														</span>
													</button>
												{/snippet}
											</Form>
											<button
												type="button"
												class="button button-quiet py-1 text-sm text-danger"
												{@attach (node: HTMLElement) => {
													if (cancelled !== milestone.id) return;
													cancelled = undefined;
													node.focus();
												}}
												onclick={() => (deleting = milestone.id)}
											>
												Delete<span class="sr-only"> {milestone.title}</span>
											</button>
										</div>
									{/if}
								</div>
							</div>
							{#if deleting === milestone.id}
								<Form
									submit={() => remove(milestone.id)}
									class="mt-3 flex flex-wrap items-center gap-3 border-t border-line pt-3"
								>
									{#snippet children(pending)}
										<p class="text-sm">
											Delete {milestone.title}? Its issues stay, without a milestone.
										</p>
										<button
											type="submit"
											class="button button-danger py-1"
											disabled={pending}
											{@attach (node: HTMLElement) => node.focus()}
										>
											Delete milestone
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
				{#if data.state === 'open'}
					There are no open milestones.
				{:else if data.state === 'closed'}
					There are no closed milestones.
				{:else}
					This repository has no milestones yet.
				{/if}
			</p>
		{/if}
	</section>

	{#if manage}
		<section aria-labelledby="new-milestone-heading">
			<h2 id="new-milestone-heading" class="mb-4 text-xl font-semibold">New milestone</h2>
			<Form submit={create} class="panel flex flex-col gap-4">
				{#snippet children(pending)}
					{@render fields(draft)}
					<button type="submit" class="button self-start" disabled={pending || !draft.title.trim()}>
						{pending ? 'Creating…' : 'Create milestone'}
					</button>
				{/snippet}
			</Form>
		</section>
	{/if}
</div>
