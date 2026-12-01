<script lang="ts">
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import type { LayoutProps } from './$types';

	let { children }: LayoutProps = $props();

	const links = [
		{ href: resolve('/settings/profile'), label: 'Profile' },
		{ href: resolve('/settings/tokens'), label: 'Access tokens' },
		{ href: resolve('/settings/keys'), label: 'SSH keys' }
	];
</script>

<div class="mx-auto max-w-6xl px-4 py-8 sm:px-6">
	<h1 class="mb-6 text-3xl font-bold">Settings</h1>
	<div class="grid gap-8 md:grid-cols-[12rem_minmax(0,1fr)]">
		<nav aria-label="Settings">
			<ul class="flex gap-1 overflow-x-auto md:flex-col">
				{#each links as link (link.href)}
					<li>
						<a
							href={link.href}
							aria-current={page.url.pathname === link.href ? 'page' : undefined}
							class="block rounded-md border-l-3 border-transparent px-3 py-2 whitespace-nowrap text-muted hover:bg-band hover:text-ink aria-[current=page]:border-accent aria-[current=page]:bg-surface aria-[current=page]:font-semibold aria-[current=page]:text-ink"
						>
							{link.label}
						</a>
					</li>
				{/each}
			</ul>
		</nav>
		<div class="flex min-w-0 flex-col gap-8">
			{@render children()}
		</div>
	</div>
</div>
