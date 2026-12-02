<script lang="ts">
	import { tick } from 'svelte';
	import { refreshAll } from '$app/navigation';
	import { api, ApiError, tidyMatcher } from '#lib/api.ts';
	import Form from '#lib/components/Form.svelte';
	import MatcherField from '#lib/components/MatcherField.svelte';
	import MemberPicker from '#lib/components/MemberPicker.svelte';
	import { RESTRICTIONS } from '#lib/constants.ts';
	import type { Matcher, Restriction, RestrictionDraft, RestrictionKind } from '#lib/types';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const { owner, name } = $derived(data.repo);
	const candidates = $derived(data.members.map(({ username }) => username));

	const blank = (): RestrictionDraft => ({
		matcher: { kind: 'branch', value: '' },
		kind: 'read_only',
		exempt: []
	});

	let draft = $state(blank());
	let editing: ({ id: number } & RestrictionDraft) | undefined = $state();
	let deleting: number | undefined = $state();
	let cancelled: number | undefined = $state();
	let moving = $state(false);
	let moved = $state('');
	let failure = $state('');

	const tidy = ({ matcher, kind, exempt }: RestrictionDraft) => ({
		matcher: tidyMatcher(matcher),
		kind,
		exempt
	});

	const label = (kind: RestrictionKind) =>
		RESTRICTIONS.find((option) => option.kind === kind)?.label ?? kind;

	const where = (matcher: Matcher) => (matcher.kind === 'any' ? 'any branch' : matcher.value);

	const create = async () => {
		await api.createRestriction(owner, name, tidy(draft));
		await refreshAll();
		draft = blank();
	};

	const save = async ({ id, ...restriction }: { id: number } & RestrictionDraft) => {
		await api.updateRestriction(owner, name, id, tidy(restriction));
		editing = undefined;
		await refreshAll();
	};

	const remove = async (id: number) => {
		await api.deleteRestriction(owner, name, id);
		deleting = undefined;
		await refreshAll();
	};

	const move = async (from: Restriction, to: Restriction, direction: 'up' | 'down') => {
		if (moving) return;
		moving = true;
		moved = '';
		failure = '';
		try {
			await api.orderRestrictions(owner, name, {
				ids: data.restrictions.map(({ id }) =>
					id === from.id ? to.id : id === to.id ? from.id : id
				)
			});
			await refreshAll();
			moved = `Moved ${label(from.kind)} on ${where(from.matcher)} ${direction}.`;
		} catch (caught) {
			failure = caught instanceof ApiError ? caught.message : 'Moving failed. Try again.';
			await refreshAll();
			if (!(caught instanceof ApiError)) throw caught;
		} finally {
			moving = false;
		}
		await tick();
		const other = direction === 'up' ? 'down' : 'up';
		(
			document.getElementById(`move-${direction}-${from.id}`) ??
			document.getElementById(`move-${other}-${from.id}`)
		)?.focus();
	};
</script>

<svelte:head>
	<title>Branch permissions – {owner}/{name} – kibotos</title>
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

{#snippet fields(restriction: RestrictionDraft)}
	<MatcherField
		{owner}
		repo={name}
		name="matcher"
		legend="Branches"
		bind:matcher={restriction.matcher}
	/>
	<fieldset class="flex flex-col gap-2">
		<legend class="mb-1 font-semibold">Restriction</legend>
		{#each RESTRICTIONS as option (option.kind)}
			<label class="flex items-start gap-2">
				<input
					type="radio"
					name="kind"
					value={option.kind}
					checked={restriction.kind === option.kind}
					onchange={() => (restriction.kind = option.kind)}
					class="mt-1"
				/>
				<span>
					<span class="font-semibold">{option.label}</span>
					<span class="block text-sm text-muted">{option.hint}</span>
				</span>
			</label>
		{/each}
	</fieldset>
	<MemberPicker
		name="exempt"
		legend="Exemptions (optional)"
		hint="These people can still make the changes. With nobody ticked, the restriction applies to everyone, owners included."
		empty="Add collaborators to this repository to exempt them."
		{candidates}
		bind:selected={restriction.exempt}
	/>
{/snippet}

<div class="flex max-w-3xl flex-col gap-10">
	<section aria-labelledby="restrictions-heading">
		<h2 id="restrictions-heading" class="mb-1 text-xl font-semibold">Branch permissions</h2>
		<p class="mb-4 text-muted">
			Restrictions apply to pushes over HTTP and SSH and to pull request merges. Every restriction
			that matches a branch applies; the first one in this list is the one a refused push names.
		</p>
		{#if failure}
			<p class="mb-4 font-semibold text-danger" role="alert">{failure}</p>
		{/if}
		<p class="sr-only" role="status">{moved}</p>
		{#if data.restrictions.length}
			<ol
				aria-labelledby="restrictions-heading"
				aria-busy={moving}
				class="divide-y divide-line rounded-md border border-line bg-surface"
			>
				{#each data.restrictions as restriction, index (restriction.id)}
					{@const above = data.restrictions[index - 1]}
					{@const below = data.restrictions[index + 1]}
					{@const summary = `${label(restriction.kind)} on ${where(restriction.matcher)}`}
					<li class="px-4 py-3">
						{#if editing?.id === restriction.id}
							{@const current = editing}
							<Form submit={() => save(current)} class="flex flex-col gap-4">
								{#snippet children(pending)}
									{@render fields(current)}
									<div class="flex gap-2">
										<button type="submit" class="button py-1" disabled={pending}>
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
								<span class="hidden font-mono text-sm text-muted sm:block" aria-hidden="true">
									{index + 1}
								</span>
								<div class="min-w-0 flex-1">
									<p class="flex flex-wrap items-center gap-x-1.5 gap-y-1">
										<span class="font-semibold">{label(restriction.kind)}</span>
										on {@render refs(restriction.matcher)}
									</p>
									<p class="mt-0.5 text-sm break-words text-muted">
										{restriction.exempt.length
											? `Except ${restriction.exempt.join(', ')}`
											: 'Applies to everyone, owners included'}
									</p>
								</div>
								<div class="flex shrink-0 flex-wrap gap-2">
									{#if above}
										<button
											type="button"
											id="move-up-{restriction.id}"
											class="button button-quiet px-2 py-1 text-sm"
											onclick={() => move(restriction, above, 'up')}
										>
											<svg viewBox="0 0 16 16" class="size-4" aria-hidden="true">
												<path
													d="M8 13V3m-4 4 4-4 4 4"
													fill="none"
													stroke="currentColor"
													stroke-width="1.75"
												/>
											</svg>
											<span class="sr-only">Move {summary} up</span>
										</button>
									{/if}
									{#if below}
										<button
											type="button"
											id="move-down-{restriction.id}"
											class="button button-quiet px-2 py-1 text-sm"
											onclick={() => move(restriction, below, 'down')}
										>
											<svg viewBox="0 0 16 16" class="size-4" aria-hidden="true">
												<path
													d="M8 3v10m-4-4 4 4 4-4"
													fill="none"
													stroke="currentColor"
													stroke-width="1.75"
												/>
											</svg>
											<span class="sr-only">Move {summary} down</span>
										</button>
									{/if}
									<button
										type="button"
										class="button button-quiet py-1 text-sm"
										onclick={() => {
											deleting = undefined;
											editing = {
												id: restriction.id,
												matcher: { ...restriction.matcher },
												kind: restriction.kind,
												exempt: [...restriction.exempt]
											};
										}}
									>
										Edit<span class="sr-only"> {summary}</span>
									</button>
									<button
										type="button"
										class="button button-quiet py-1 text-sm text-danger"
										{@attach (node: HTMLElement) => {
											if (cancelled !== restriction.id) return;
											cancelled = undefined;
											node.focus();
										}}
										onclick={() => (deleting = restriction.id)}
									>
										Delete<span class="sr-only"> {summary}</span>
									</button>
								</div>
							</div>
							{#if deleting === restriction.id}
								<Form
									submit={() => remove(restriction.id)}
									class="mt-3 flex flex-wrap items-center gap-3 border-t border-line pt-3"
								>
									{#snippet children(pending)}
										<p class="text-sm">Delete {summary}? Pushes it refused will be accepted.</p>
										<button
											type="submit"
											class="button button-danger py-1"
											disabled={pending}
											{@attach (node: HTMLElement) => node.focus()}
										>
											Delete restriction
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
			</ol>
		{:else}
			<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
				No branch is protected yet. Anyone who can push can also force-push and delete any branch.
			</p>
		{/if}
	</section>

	<section aria-labelledby="new-restriction-heading">
		<h2 id="new-restriction-heading" class="mb-4 text-xl font-semibold">Add a restriction</h2>
		<Form submit={create} class="panel flex flex-col gap-6">
			{#snippet children(pending)}
				{@render fields(draft)}
				<button type="submit" class="button self-start" disabled={pending}>
					{pending ? 'Adding…' : 'Add restriction'}
				</button>
			{/snippet}
		</Form>
	</section>
</div>
