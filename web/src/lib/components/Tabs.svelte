<script lang="ts">
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { atLeast, treeHref } from '#lib/api.ts';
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
			href: resolve('/[owner]/[repo]/settings', params),
			label: 'Settings',
			shown: atLeast(repo.role, 'maintainer'),
			current: page.route.id === '/[owner]/[repo]/settings'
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
				</a>
			</li>
		{/each}
	</ul>
</nav>
