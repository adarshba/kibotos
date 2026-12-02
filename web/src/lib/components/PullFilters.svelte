<script lang="ts">
	import { goto } from '$app/navigation';
	import { pullsHref } from '#lib/api.ts';
	import { PULL_STATES } from '#lib/constants.ts';
	import type { PullQuery, PullState } from '#lib/types';

	let {
		owner,
		repo,
		query,
		counts,
		people
	}: {
		owner: string;
		repo: string;
		query: PullQuery;
		counts: Record<PullState, number>;
		people: string[];
	} = $props();

	const filters = [
		{ key: 'author', label: 'Author' },
		{ key: 'reviewer', label: 'Reviewer' }
	] as const;

	const narrowed = $derived(filters.some(({ key }) => query[key] !== undefined));

	const picker = (current: string | undefined) => {
		if (current === undefined) return { selected: '', names: people };
		const selected = people.find((name) => name.toLowerCase() === current.toLowerCase());
		return selected === undefined
			? { selected: current, names: [current, ...people] }
			: { selected, names: people };
	};

	const narrow = (change: Partial<PullQuery>) =>
		goto(pullsHref(owner, repo, { ...query, ...change, page: 1 }), { reset: false });
</script>

<div class="mb-4 flex flex-col gap-3 md:flex-row md:items-end md:justify-between">
	<nav
		aria-label="Pull request state"
		class="flex self-start overflow-x-auto rounded-md border border-line bg-surface"
	>
		{#each PULL_STATES as option (option.state)}
			<a
				href={pullsHref(owner, repo, { ...query, state: option.state, page: 1 })}
				aria-current={query.state === option.state ? 'page' : undefined}
				class="flex items-center gap-2 border-line px-3 py-1.5 text-sm whitespace-nowrap text-muted not-first:border-l hover:bg-band hover:text-ink aria-[current=page]:bg-ink aria-[current=page]:font-semibold aria-[current=page]:text-surface"
			>
				{option.label}
				<span class="tabular-nums">{counts[option.state]}</span>
			</a>
		{/each}
	</nav>

	<div class="flex flex-wrap items-end gap-3">
		{#each filters as filter (filter.key)}
			{@const { selected, names } = picker(query[filter.key])}
			<label class="flex min-w-0 flex-1 flex-col gap-1 text-sm sm:w-48 sm:flex-none">
				<span class="text-muted">{filter.label}</span>
				<select
					class="input py-1.5 text-sm"
					value={selected}
					onchange={(event) => narrow({ [filter.key]: event.currentTarget.value || undefined })}
				>
					<option value="">Anyone</option>
					{#each names as name (name)}
						<option value={name}>{name}</option>
					{/each}
				</select>
			</label>
		{/each}
		{#if narrowed}
			<a
				href={pullsHref(owner, repo, { state: query.state })}
				class="rounded-sm py-1.5 text-sm text-ink underline underline-offset-2"
			>
				Clear filters
			</a>
		{/if}
	</div>
</div>
