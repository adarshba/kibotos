<script lang="ts">
	import { goto } from '$app/navigation';
	import { issuesHref } from '#lib/api.ts';
	import { ISSUE_SEARCH_LIMIT } from '#lib/constants.ts';
	import type { IssueFilter, IssueQuery, IssueState } from '#lib/types';

	let {
		owner,
		repo,
		query,
		counts,
		choices
	}: {
		owner: string;
		repo: string;
		query: IssueQuery;
		counts: Record<IssueState, number>;
		choices: Record<IssueFilter, string[]>;
	} = $props();

	let text = $derived(query.q ?? '');

	const filters = [
		{ key: 'label', label: 'Label' },
		{ key: 'milestone', label: 'Milestone' },
		{ key: 'author', label: 'Author' },
		{ key: 'assignee', label: 'Assignee' }
	] as const satisfies readonly { key: IssueFilter; label: string }[];

	const states = [
		{ state: 'open', label: 'Open' },
		{ state: 'closed', label: 'Closed' }
	] as const satisfies readonly { state: IssueState; label: string }[];

	const narrowed = $derived(
		Boolean(query.q) || filters.some(({ key }) => query[key] !== undefined)
	);

	const picker = (key: IssueFilter) => {
		const current = query[key];
		const known = choices[key];
		if (current === undefined) return { selected: '', names: known };
		const selected = known.find((name) => name.toLowerCase() === current.toLowerCase());
		return selected === undefined
			? { selected: current, names: [current, ...known] }
			: { selected, names: known };
	};

	const narrow = (change: Partial<IssueQuery>) =>
		goto(issuesHref(owner, repo, { ...query, ...change, page: 1 }), { reset: false });
</script>

<div class="mb-4 flex flex-col gap-3">
	<div class="flex flex-wrap items-center justify-between gap-3">
		<nav
			aria-label="Issue state"
			class="flex overflow-hidden rounded-md border border-line bg-surface"
		>
			{#each states as option (option.state)}
				<a
					href={issuesHref(owner, repo, { ...query, state: option.state, page: 1 })}
					aria-current={query.state === option.state ? 'page' : undefined}
					class="flex items-center gap-2 border-line px-3 py-1.5 text-sm text-muted not-first:border-l hover:bg-band hover:text-ink aria-[current=page]:bg-ink aria-[current=page]:font-semibold aria-[current=page]:text-surface"
				>
					{option.label}
					<span class="tabular-nums">{counts[option.state]}</span>
				</a>
			{/each}
		</nav>

		<form
			role="search"
			class="flex w-full min-w-0 sm:w-80"
			onsubmit={(event) => {
				event.preventDefault();
				void narrow({ q: text.trim() || undefined });
			}}
		>
			<label for="issue-search" class="sr-only">Search issues</label>
			<input
				id="issue-search"
				type="search"
				bind:value={text}
				maxlength={ISSUE_SEARCH_LIMIT}
				placeholder="Search titles and descriptions"
				class="input rounded-r-none py-1.5"
			/>
			<button type="submit" class="button button-quiet rounded-l-none border-l-0 py-1.5 text-sm">
				Search
			</button>
		</form>
	</div>

	<div class="grid grid-cols-2 gap-3 md:grid-cols-4">
		{#each filters as filter (filter.key)}
			{@const { selected, names } = picker(filter.key)}
			<label class="flex min-w-0 flex-col gap-1 text-sm">
				<span class="text-muted">{filter.label}</span>
				<select
					class="input py-1.5 text-sm"
					value={selected}
					onchange={(event) => narrow({ [filter.key]: event.currentTarget.value || undefined })}
				>
					<option value="">Any</option>
					{#each names as name (name)}
						<option value={name}>{name}</option>
					{/each}
				</select>
			</label>
		{/each}
	</div>

	{#if narrowed}
		<p>
			<a
				href={issuesHref(owner, repo, { state: query.state })}
				class="rounded-sm text-sm text-ink underline underline-offset-2"
			>
				Clear search and filters
			</a>
		</p>
	{/if}
</div>
