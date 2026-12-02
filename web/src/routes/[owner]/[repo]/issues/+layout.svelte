<script lang="ts">
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { loginHref } from '#lib/api.ts';
	import type { LayoutProps } from './$types';

	let { data, children }: LayoutProps = $props();

	const params = $derived({ owner: data.repo.owner, repo: data.repo.name });

	const links = $derived([
		{
			href: resolve('/[owner]/[repo]/issues', params),
			label: 'Issues',
			current:
				page.route.id === '/[owner]/[repo]/issues' ||
				page.route.id === '/[owner]/[repo]/issues/new' ||
				page.route.id === '/[owner]/[repo]/issues/[number=integer]'
		},
		{
			href: resolve('/[owner]/[repo]/issues/labels', params),
			label: 'Labels',
			current: page.route.id === '/[owner]/[repo]/issues/labels'
		},
		{
			href: resolve('/[owner]/[repo]/issues/milestones', params),
			label: 'Milestones',
			current: page.route.id === '/[owner]/[repo]/issues/milestones'
		}
	]);

	const create = $derived(resolve('/[owner]/[repo]/issues/new', params));
</script>

<div class="mb-6 flex flex-wrap items-center justify-between gap-3">
	<nav aria-label="Issue tracker">
		<ul class="flex gap-1 overflow-x-auto">
			{#each links as link (link.label)}
				<li>
					<a
						href={link.href}
						aria-current={link.current ? 'page' : undefined}
						class="block rounded-md px-3 py-1.5 whitespace-nowrap text-muted hover:bg-band hover:text-ink aria-[current=page]:bg-surface aria-[current=page]:font-semibold aria-[current=page]:text-ink aria-[current=page]:shadow-[inset_0_0_0_1px_var(--color-line)]"
					>
						{link.label}
					</a>
				</li>
			{/each}
		</ul>
	</nav>
	{#if page.route.id !== '/[owner]/[repo]/issues/new'}
		<a
			href={data.viewer ? create : loginHref({ pathname: create, search: '' })}
			class="button py-1.5"
		>
			New issue
		</a>
	{/if}
</div>

{@render children()}
