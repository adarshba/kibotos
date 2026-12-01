<script lang="ts">
	import type { ResolvedPathname } from '$app/types';

	let {
		root,
		path,
		href
	}: { root: string; path: string; href: (path: string) => ResolvedPathname } = $props();

	const crumbs = $derived(
		path
			.split('/')
			.filter(Boolean)
			.map((segment, index, segments) => ({
				segment,
				href: href(segments.slice(0, index + 1).join('/'))
			}))
	);
</script>

<nav aria-label="Path" class="min-w-0">
	<ol class="flex flex-wrap items-center gap-x-1 font-mono text-sm break-all">
		<li>
			<a
				href={href('')}
				aria-current={crumbs.length ? undefined : 'page'}
				class="rounded-sm font-semibold text-ink hover:underline aria-[current=page]:no-underline"
			>
				{root}
			</a>
		</li>
		{#each crumbs as crumb, index (crumb.href)}
			<li class="flex items-center gap-x-1">
				<span class="text-muted" aria-hidden="true">/</span>
				{#if index === crumbs.length - 1}
					<span aria-current="page" class="font-semibold">{crumb.segment}</span>
				{:else}
					<a href={crumb.href} class="rounded-sm text-ink hover:underline">{crumb.segment}</a>
				{/if}
			</li>
		{/each}
	</ol>
</nav>
