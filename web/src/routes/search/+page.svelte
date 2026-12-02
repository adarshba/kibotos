<script lang="ts">
	import { resolve } from '$app/paths';
	import { issueHref, pullHref, searchHref, treeHref } from '#lib/api.ts';
	import Highlight from '#lib/components/Highlight.svelte';
	import IssueState from '#lib/components/IssueState.svelte';
	import Pager from '#lib/components/Pager.svelte';
	import PullState from '#lib/components/PullState.svelte';
	import { SEARCH_LIMIT, SEARCH_TYPES } from '#lib/constants.ts';
	import { compactCount, marks, relativeTime } from '#lib/format.ts';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const query = $derived(data.query);
	const tabs = $derived(
		SEARCH_TYPES.map((option) => ({
			...option,
			href: searchHref({ ...query, type: option.type, page: 1 }),
			count: option.type === 'code' ? undefined : data.result?.counts[option.type]
		}))
	);
	const label = $derived(SEARCH_TYPES.find((option) => option.type === query.type)?.label);
</script>

<svelte:head>
	<title>{query.q ? `${query.q} – Search` : 'Search'} – kibotos</title>
</svelte:head>

<div class="mx-auto max-w-4xl px-4 py-8 sm:px-6">
	<h1 class="mb-6 text-3xl font-bold">Search</h1>

	<form
		role="search"
		action={resolve('/search')}
		class="panel mb-6 grid gap-4 sm:grid-cols-[minmax(0,1fr)_14rem_auto] sm:items-end"
	>
		<label class="flex flex-col gap-1">
			<span class="font-semibold">Search for</span>
			<input
				type="search"
				name="q"
				value={query.q}
				required
				maxlength={SEARCH_LIMIT}
				class="input"
				{@attach (node: HTMLInputElement) => {
					if (!query.q) node.focus();
				}}
			/>
		</label>
		<label class="flex flex-col gap-1">
			<span class="font-semibold">In repository</span>
			<input
				name="repo"
				value={query.repo ?? ''}
				placeholder="owner/name"
				autocomplete="off"
				autocapitalize="none"
				spellcheck="false"
				class="input"
			/>
		</label>
		<input type="hidden" name="type" value={query.type} />
		<button type="submit" class="button">Search</button>
	</form>

	{#if query.q}
		<nav
			aria-label="Result types"
			class="mb-6 overflow-x-auto overflow-y-hidden border-b border-line"
		>
			<ul class="-mb-px flex gap-1 whitespace-nowrap">
				{#each tabs as tab (tab.type)}
					<li>
						<a
							href={tab.href}
							aria-current={tab.type === query.type ? 'page' : undefined}
							class="flex items-center gap-2 border-b-3 border-transparent px-3 py-2.5 text-muted hover:text-ink aria-[current=page]:border-accent aria-[current=page]:font-semibold aria-[current=page]:text-ink"
						>
							{tab.label}
							{#if tab.count !== undefined}
								<span class="badge">{compactCount(tab.count)}</span>
							{/if}
						</a>
					</li>
				{/each}
			</ul>
		</nav>

		{#if data.failure}
			<p class="rounded-md border border-dashed border-line px-4 py-10 text-center" role="alert">
				{data.failure}
				{#if query.type === 'code' && !query.repo}
					<span class="mt-1 block text-muted">
						Code search looks at one repository’s default branch. Fill in “In repository”.
					</span>
				{/if}
			</p>
		{:else if data.result?.hits.length}
			<h2 class="sr-only">{label}</h2>
			<ul class="divide-y divide-line rounded-md border border-line bg-surface">
				{#each data.result.hits as hit, index (index)}
					<li class="px-4 py-3">
						{#if hit.type === 'repo'}
							<a
								href={resolve('/[owner]/[repo]', { owner: hit.repo.owner, repo: hit.repo.name })}
								class="rounded-sm font-display text-lg font-semibold break-words text-ink hover:underline"
							>
								<span class="font-normal text-muted">{hit.repo.owner}/</span>{hit.repo.name}
							</a>
							{#if hit.repo.visibility === 'private'}
								<span class="badge ml-2">Private</span>
							{/if}
							{#if hit.repo.description}
								<p class="mt-1 break-words text-muted">{hit.repo.description}</p>
							{/if}
							<p class="mt-1 text-sm text-muted">
								<time datetime={hit.repo.updated_at}>
									Updated {relativeTime(hit.repo.updated_at)}
								</time>
							</p>
						{:else if hit.type === 'code'}
							{@const repo = data.repo}
							{#if repo}
								<a
									href="{treeHref(
										repo.owner,
										repo.name,
										repo.default_branch,
										hit.path
									)}#L{hit.line}"
									class="rounded-sm font-mono text-sm font-semibold break-all text-ink hover:underline"
								>
									{hit.path}:{hit.line}
								</a>
							{:else}
								<p class="font-mono text-sm font-semibold break-all">{hit.path}:{hit.line}</p>
							{/if}
							<pre
								class="mt-1 overflow-x-auto rounded-md bg-band px-3 py-1.5 font-mono text-sm"><Highlight
									segments={marks(hit.text, query.q)}
								/></pre>
						{:else}
							{@const [owner = '', name = ''] = hit.repo.split('/')}
							<div class="flex items-start gap-2">
								{#if hit.type === 'issue'}
									<IssueState state={hit.state} class="mt-1" />
								{:else}
									<PullState state={hit.state} class="mt-1" />
								{/if}
								<div class="min-w-0">
									<a
										href={hit.type === 'issue'
											? issueHref(owner, name, hit.number)
											: pullHref(owner, name, hit.number)}
										class="rounded-sm font-semibold break-words text-ink hover:underline"
									>
										{hit.title}
									</a>
									<p class="text-sm text-muted">
										{hit.repo}#{hit.number}
									</p>
									{#if hit.snippet.length}
										<p class="mt-1 text-sm break-words">
											<Highlight segments={hit.snippet} />
										</p>
									{/if}
								</div>
							</div>
						{/if}
					</li>
				{/each}
			</ul>
			{#if data.result.truncated}
				<p class="mt-3 text-sm text-muted">
					Code search stops at 100 lines or after 5 seconds, so some matches are not shown. Narrow
					the search to see the rest.
				</p>
			{/if}
			<Pager current={query.page} more={data.result.more} />
		{:else}
			<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
				No {label?.toLowerCase()} match “{query.q}”{query.repo ? ` in ${query.repo}` : ''}.
			</p>
		{/if}
	{:else}
		<p class="text-muted">
			Find repositories, issues and pull requests you can read. Add a repository to search its code.
		</p>
	{/if}
</div>
