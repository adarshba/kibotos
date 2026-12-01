<script lang="ts">
	import { resolve } from '$app/paths';
	import { SECTIONS } from '#lib/constants.ts';
	import { compactCount } from '#lib/format.ts';
	import type { Repo } from '#lib/types';

	let { repo, current }: { repo: Repo; current?: string } = $props();

	const params = $derived({ owner: repo.owner, repo: repo.name });

	const tab =
		'flex items-center gap-2 border-b-3 border-transparent px-3 py-2.5 text-muted hover:text-ink aria-[current=page]:border-accent aria-[current=page]:font-semibold aria-[current=page]:text-ink';
</script>

<nav aria-label="Repository" class="-mb-px overflow-x-auto">
	<ul class="flex gap-1 whitespace-nowrap">
		<li>
			<a
				href={resolve('/[owner]/[repo]', params)}
				aria-current={current ? undefined : 'page'}
				class={tab}
			>
				Overview
			</a>
		</li>
		{#each SECTIONS as section (section.slug)}
			<li>
				<a
					href={resolve('/[owner]/[repo]/[section]', { ...params, section: section.slug })}
					aria-current={current === section.slug ? 'page' : undefined}
					class={tab}
				>
					{section.label}
					{#if 'count' in section}
						<span class="rounded-full bg-badge px-2 text-xs font-semibold text-ink">
							{compactCount(repo.counts[section.count])}
						</span>
					{/if}
				</a>
			</li>
		{/each}
	</ul>
</nav>
