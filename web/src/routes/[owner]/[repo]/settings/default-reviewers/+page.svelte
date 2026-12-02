<script lang="ts">
	import { refreshAll } from '$app/navigation';
	import { api, tidyMatcher } from '#lib/api.ts';
	import Field from '#lib/components/Field.svelte';
	import Form from '#lib/components/Form.svelte';
	import MatcherField from '#lib/components/MatcherField.svelte';
	import MemberPicker from '#lib/components/MemberPicker.svelte';
	import { MAX_DEFAULT_REVIEWERS } from '#lib/constants.ts';
	import type { Matcher, ReviewerCondition, ReviewerConditionRequest } from '#lib/types';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const { owner, name } = $derived(data.repo);
	const candidates = $derived(data.members.map(({ username }) => username));

	const blank = (): ReviewerConditionRequest => ({
		source: { kind: 'any' },
		target: { kind: 'branch', value: data.repo.default_branch },
		reviewers: [],
		required_approvals: 0
	});

	let draft = $state(blank());
	let editing: ({ id: number } & ReviewerConditionRequest) | undefined = $state();
	let deleting: number | undefined = $state();
	let cancelled: number | undefined = $state();

	const tidy = ({ source, target, reviewers, required_approvals }: ReviewerConditionRequest) => ({
		source: tidyMatcher(source),
		target: tidyMatcher(target),
		reviewers,
		required_approvals
	});

	const where = (matcher: Matcher) => (matcher.kind === 'any' ? 'any branch' : matcher.value);

	const summary = ({ source, target }: ReviewerCondition) =>
		`from ${where(source)} into ${where(target)}`;

	const create = async () => {
		await api.createReviewerCondition(owner, name, tidy(draft));
		await refreshAll();
		draft = blank();
	};

	const save = async ({ id, ...condition }: { id: number } & ReviewerConditionRequest) => {
		await api.updateReviewerCondition(owner, name, id, tidy(condition));
		editing = undefined;
		await refreshAll();
	};

	const remove = async (id: number) => {
		await api.deleteReviewerCondition(owner, name, id);
		deleting = undefined;
		await refreshAll();
	};

	const approvals = (count: number) =>
		count === 0
			? 'No approvals required from them'
			: `${count} of them must approve before a merge`;
</script>

<svelte:head>
	<title>Default reviewers – {owner}/{name} – kibotos</title>
</svelte:head>

{#snippet refs(matcher: Matcher)}
	{#if matcher.kind === 'any'}
		any branch
	{:else}
		<code class="font-mono break-all text-ink">{matcher.value}</code>
		{#if matcher.kind === 'pattern'}
			<span class="badge">pattern</span>
		{/if}
	{/if}
{/snippet}

{#snippet fields(condition: ReviewerConditionRequest)}
	<div class="grid gap-6 lg:grid-cols-2">
		<MatcherField
			{owner}
			repo={name}
			name="source"
			legend="Source branch"
			bind:matcher={condition.source}
		/>
		<MatcherField
			{owner}
			repo={name}
			name="target"
			legend="Target branch"
			bind:matcher={condition.target}
		/>
	</div>
	<MemberPicker
		name="reviewers"
		legend="Reviewers"
		hint="Up to {MAX_DEFAULT_REVIEWERS}. The author of a pull request is never added as its reviewer."
		empty="Add collaborators to this repository to make them default reviewers."
		{candidates}
		bind:selected={condition.reviewers}
	/>
	<Field
		name="required_approvals"
		label="Required approvals"
		hint="How many of these reviewers must approve before a merge, at most one per reviewer. If the author is one of them, fewer may be needed."
	>
		{#snippet children(field)}
			<input
				{...field}
				type="number"
				min="0"
				max={condition.reviewers.length}
				required
				bind:value={condition.required_approvals}
				class="input w-24"
			/>
		{/snippet}
	</Field>
{/snippet}

<div class="flex max-w-3xl flex-col gap-10">
	<section aria-labelledby="conditions-heading">
		<h2 id="conditions-heading" class="mb-1 text-xl font-semibold">Default reviewers</h2>
		<p class="mb-4 text-muted">
			When a pull request is opened or retargeted, the reviewers of every matching condition are
			added to it. A condition that requires approvals adds a merge check.
		</p>
		{#if data.conditions.length}
			<ul
				aria-labelledby="conditions-heading"
				class="divide-y divide-line rounded-md border border-line bg-surface"
			>
				{#each data.conditions as condition (condition.id)}
					<li class="px-4 py-3">
						{#if editing?.id === condition.id}
							{@const current = editing}
							<Form submit={() => save(current)} class="flex flex-col gap-6">
								{#snippet children(pending)}
									{@render fields(current)}
									<div class="flex gap-2">
										<button
											type="submit"
											class="button py-1"
											disabled={pending || !current.reviewers.length}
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
							<div class="flex flex-col gap-3 sm:flex-row sm:items-center">
								<div class="min-w-0 flex-1">
									<p class="flex flex-wrap items-center gap-x-1.5 gap-y-1">
										From {@render refs(condition.source)} into {@render refs(condition.target)}
									</p>
									<p class="mt-0.5 text-sm break-words">
										<span class="font-semibold">{condition.reviewers.join(', ')}</span>
										<span class="text-muted">· {approvals(condition.required_approvals)}</span>
									</p>
								</div>
								<div class="flex shrink-0 gap-2">
									<button
										type="button"
										class="button button-quiet py-1 text-sm"
										onclick={() => {
											deleting = undefined;
											editing = {
												id: condition.id,
												source: { ...condition.source },
												target: { ...condition.target },
												reviewers: [...condition.reviewers],
												required_approvals: condition.required_approvals
											};
										}}
									>
										Edit<span class="sr-only"> reviewers {summary(condition)}</span>
									</button>
									<button
										type="button"
										class="button button-quiet py-1 text-sm text-danger"
										{@attach (node: HTMLElement) => {
											if (cancelled !== condition.id) return;
											cancelled = undefined;
											node.focus();
										}}
										onclick={() => (deleting = condition.id)}
									>
										Delete<span class="sr-only"> reviewers {summary(condition)}</span>
									</button>
								</div>
							</div>
							{#if deleting === condition.id}
								<Form
									submit={() => remove(condition.id)}
									class="mt-3 flex flex-wrap items-center gap-3 border-t border-line pt-3"
								>
									{#snippet children(pending)}
										<p class="text-sm">
											Delete the reviewers {summary(condition)}? Pull requests keep the reviewers
											they already have.
										</p>
										<button
											type="submit"
											class="button button-danger py-1"
											disabled={pending}
											{@attach (node: HTMLElement) => node.focus()}
										>
											Delete condition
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
				No default reviewers yet. Pull requests get only the reviewers their authors pick.
			</p>
		{/if}
	</section>

	<section aria-labelledby="new-condition-heading">
		<h2 id="new-condition-heading" class="mb-4 text-xl font-semibold">Add default reviewers</h2>
		<Form submit={create} class="panel flex flex-col gap-6">
			{#snippet children(pending)}
				{@render fields(draft)}
				<button
					type="submit"
					class="button self-start"
					disabled={pending || !draft.reviewers.length}
				>
					{pending ? 'Adding…' : 'Add default reviewers'}
				</button>
			{/snippet}
		</Form>
	</section>
</div>
