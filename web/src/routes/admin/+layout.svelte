<script lang="ts">
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import type { LayoutProps } from './$types';

	let { children }: LayoutProps = $props();

	const tabs = $derived([
		{
			href: resolve('/admin/runners'),
			label: 'Runners',
			current: page.route.id === '/admin/runners'
		},
		{
			href: resolve('/admin/imports'),
			label: 'Imports',
			current: page.route.id?.startsWith('/admin/imports') ?? false
		}
	]);
</script>

<div class="mx-auto max-w-4xl px-4 py-8 sm:px-6">
	<header class="mb-8 border-b border-line">
		<h1 class="text-3xl font-bold">Administration</h1>
		<nav aria-label="Administration" class="mt-4 -mb-px overflow-x-auto">
			<ul class="flex gap-1 whitespace-nowrap">
				{#each tabs as tab (tab.href)}
					<li>
						<a
							href={tab.href}
							aria-current={tab.current ? 'page' : undefined}
							class="flex items-center gap-2 border-b-3 border-transparent px-3 py-2 text-muted hover:text-ink aria-[current=page]:border-accent aria-[current=page]:font-semibold aria-[current=page]:text-ink"
						>
							{tab.label}
						</a>
					</li>
				{/each}
			</ul>
		</nav>
	</header>
	{@render children()}
</div>
