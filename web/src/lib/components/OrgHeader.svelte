<script lang="ts">
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { ORG_ROLES } from '#lib/constants.ts';
	import type { Owner } from '#lib/types';

	let { org, signedIn }: { org: Owner; signedIn: boolean } = $props();

	const initial = $derived(Array.from(org.display_name || org.name)[0]?.toUpperCase() ?? '?');
	const role = $derived(ORG_ROLES.find((option) => option.role === org.role));

	const tabs = $derived([
		{
			href: resolve('/[owner]', { owner: org.name }),
			label: 'Repositories',
			shown: true,
			current: page.route.id === '/[owner]'
		},
		{
			href: resolve('/orgs/[org]/members', { org: org.name }),
			label: 'Members',
			shown: true,
			current: page.route.id === '/orgs/[org]/members'
		},
		{
			href: resolve('/orgs/[org]/teams', { org: org.name }),
			label: 'Teams',
			shown: signedIn,
			current: page.route.id?.startsWith('/orgs/[org]/teams') ?? false
		},
		{
			href: resolve('/orgs/[org]/settings', { org: org.name }),
			label: 'Settings',
			shown: org.role === 'owner',
			current: page.route.id === '/orgs/[org]/settings'
		}
	]);
</script>

<div class="border-b border-line bg-band">
	<div class="mx-auto max-w-6xl px-4 pt-6 sm:px-6">
		<div class="mb-4 flex items-center gap-4">
			<span
				class="grid size-14 shrink-0 place-items-center rounded-md bg-ink font-display text-2xl font-bold text-surface"
				aria-hidden="true"
			>
				{initial}
			</span>
			<div class="min-w-0">
				<h1 class="flex flex-wrap items-baseline gap-x-2 text-2xl font-semibold break-words">
					{org.display_name || org.name}
					<span class="badge self-center">Organization</span>
					{#if role}
						<span class="badge self-center">{role.label}</span>
					{/if}
				</h1>
				<p class="text-muted">
					<span class="font-mono">{org.name}</span>
					{#if org.description}· <span class="break-words">{org.description}</span>{/if}
				</p>
			</div>
		</div>

		<nav aria-label="Organization" class="-mb-px overflow-x-auto">
			<ul class="flex gap-1 whitespace-nowrap">
				{#each tabs.filter((tab) => tab.shown) as tab (tab.label)}
					<li>
						<a
							href={tab.href}
							aria-current={tab.current ? 'page' : undefined}
							class="flex items-center gap-2 border-b-3 border-transparent px-3 py-2.5 text-muted hover:text-ink aria-[current=page]:border-accent aria-[current=page]:font-semibold aria-[current=page]:text-ink"
						>
							{tab.label}
						</a>
					</li>
				{/each}
			</ul>
		</nav>
	</div>
</div>
