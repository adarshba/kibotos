<script lang="ts">
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { atLeast, commitsHref, pipelinesHref, treeHref } from '#lib/api.ts';
	import { compactCount } from '#lib/format.ts';
	import type { RepoDetail } from '#lib/types';

	let { repo }: { repo: RepoDetail } = $props();

	const params = $derived({ owner: repo.owner, repo: repo.name });

	const tabs = $derived([
		{
			href: resolve('/[owner]/[repo]', params),
			label: 'Overview',
			shown: true,
			current: page.route.id === '/[owner]/[repo]'
		},
		{
			href: treeHref(repo.owner, repo.name, repo.default_branch),
			label: 'Files',
			shown: !repo.empty,
			current: page.route.id === '/[owner]/[repo]/tree/[ref]/[...path]'
		},
		{
			href: commitsHref(repo.owner, repo.name, repo.default_branch),
			label: 'Commits',
			shown: true,
			current:
				page.route.id === '/[owner]/[repo]/commits/[ref]/[...path]' ||
				page.route.id === '/[owner]/[repo]/commit/[sha]'
		},
		{
			href: resolve('/[owner]/[repo]/issues', params),
			label: 'Issues',
			count: repo.open_issues,
			shown: true,
			current: page.route.id?.startsWith('/[owner]/[repo]/issues') ?? false
		},
		{
			href: resolve('/[owner]/[repo]/pulls', params),
			label: 'Pull requests',
			count: repo.open_pulls,
			shown: true,
			current: page.route.id?.startsWith('/[owner]/[repo]/pulls') ?? false
		},
		{
			href: pipelinesHref(repo.owner, repo.name),
			label: 'Pipelines',
			shown: true,
			current: page.route.id?.startsWith('/[owner]/[repo]/pipelines') ?? false
		},
		{
			href: resolve('/[owner]/[repo]/branches', params),
			label: 'Branches',
			count: repo.branches,
			shown: true,
			current: page.route.id === '/[owner]/[repo]/branches'
		},
		{
			href: resolve('/[owner]/[repo]/tags', params),
			label: 'Tags',
			count: repo.tags,
			shown: true,
			current: page.route.id === '/[owner]/[repo]/tags'
		},
		{
			href: resolve('/[owner]/[repo]/settings', params),
			label: 'Settings',
			shown: atLeast(repo.role, 'maintainer'),
			current: page.route.id?.startsWith('/[owner]/[repo]/settings') ?? false
		}
	]);

	const tab =
		'flex items-center gap-2 border-b-3 border-transparent px-3 py-2.5 text-muted hover:text-ink aria-[current=page]:border-accent aria-[current=page]:font-semibold aria-[current=page]:text-ink';
</script>

<nav aria-label="Repository" class="-mb-px overflow-x-auto">
	<ul class="flex gap-1 whitespace-nowrap">
		{#each tabs.filter((item) => item.shown) as item (item.label)}
			<li>
				<a href={item.href} aria-current={item.current ? 'page' : undefined} class={tab}>
					{item.label}
					{#if item.count !== undefined}
						<span class="badge">{compactCount(item.count)}</span>
					{/if}
				</a>
			</li>
		{/each}
	</ul>
</nav>
