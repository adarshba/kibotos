<script lang="ts">
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import type { LayoutProps } from './$types';

	let { data, children }: LayoutProps = $props();

	const links = $derived.by(() => {
		const params = { owner: data.repo.owner, repo: data.repo.name };
		return [
			{ href: resolve('/[owner]/[repo]/settings', params), label: 'General' },
			{
				href: resolve('/[owner]/[repo]/settings/branch-permissions', params),
				label: 'Branch permissions'
			},
			{
				href: resolve('/[owner]/[repo]/settings/default-reviewers', params),
				label: 'Default reviewers'
			},
			{ href: resolve('/[owner]/[repo]/settings/webhooks', params), label: 'Webhooks' },
			{ href: resolve('/[owner]/[repo]/settings/deploy-keys', params), label: 'Deploy keys' }
		];
	});
</script>

<div class="grid grid-cols-1 gap-8 md:grid-cols-[12rem_minmax(0,1fr)]">
	<nav aria-label="Repository settings">
		<ul class="flex gap-1 overflow-x-auto md:flex-col">
			{#each links as link (link.href)}
				<li>
					<a
						href={link.href}
						aria-current={page.url.pathname === link.href ||
						(link !== links[0] && page.url.pathname.startsWith(`${link.href}/`))
							? 'page'
							: undefined}
						class="block rounded-md border-l-3 border-transparent px-3 py-2 whitespace-nowrap text-muted hover:bg-band hover:text-ink aria-[current=page]:border-accent aria-[current=page]:bg-surface aria-[current=page]:font-semibold aria-[current=page]:text-ink"
					>
						{link.label}
					</a>
				</li>
			{/each}
		</ul>
	</nav>
	<div class="min-w-0">
		{@render children()}
	</div>
</div>
