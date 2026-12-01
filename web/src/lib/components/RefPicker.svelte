<script lang="ts">
	import { afterNavigate } from '$app/navigation';
	import type { ResolvedPathname } from '$app/types';
	import { refChoices } from '#lib/api.ts';
	import type { Refs } from '#lib/types';

	let {
		refs,
		current,
		href
	}: { refs: Refs; current: string; href: (rev: string) => ResolvedPathname } = $props();

	let open = $state(false);
	let menu: HTMLDetailsElement | undefined = $state();
	let summary: HTMLElement | undefined = $state();

	const choices = $derived(refChoices(refs, current));

	const groups = $derived([
		{ label: 'Branches', refs: choices.branches },
		{ label: 'Tags', refs: choices.tags }
	]);

	afterNavigate(() => (open = false));

	const closeOutside = (event: PointerEvent) => {
		if (open && event.target instanceof Node && !menu?.contains(event.target)) open = false;
	};

	const closeOnEscape = (event: KeyboardEvent) => {
		if (event.key !== 'Escape' || !open) return;
		open = false;
		if (menu?.contains(document.activeElement)) summary?.focus();
	};
</script>

<svelte:window onpointerdown={closeOutside} onkeydown={closeOnEscape} />

<details
	class="relative"
	bind:open
	bind:this={menu}
	onfocusout={(event) => {
		if (event.relatedTarget instanceof Node && !event.currentTarget.contains(event.relatedTarget))
			open = false;
	}}
>
	<summary
		bind:this={summary}
		class="button button-quiet max-w-64 cursor-pointer list-none py-1 text-sm [&::-webkit-details-marker]:hidden"
	>
		<span class="font-normal text-muted">{choices.selected?.kind ?? 'Commit'}</span>
		<span class="truncate font-mono" title={current}>
			{choices.selected?.name ?? current.slice(0, 7)}
		</span>
		<svg viewBox="0 0 16 16" class="size-3 shrink-0" aria-hidden="true">
			<path d="m3 6 5 5 5-5" fill="none" stroke="currentColor" stroke-width="2" />
		</svg>
	</summary>
	<nav
		aria-label="Branches and tags"
		class="absolute left-0 z-10 mt-2 max-h-80 w-72 max-w-[calc(100vw-2rem)] overflow-y-auto rounded-md border border-line bg-surface py-1 text-text shadow-lg"
	>
		{#each groups.filter((group) => group.refs.length) as group (group.label)}
			<h3 class="px-4 pt-2 pb-1 font-sans text-xs font-semibold text-muted uppercase">
				{group.label}
			</h3>
			<ul>
				{#each group.refs as ref (ref.name)}
					<li>
						<a
							href={href(ref.rev)}
							aria-current={ref === choices.selected ? 'true' : undefined}
							class="block truncate px-4 py-1.5 font-mono text-sm hover:bg-band aria-[current=true]:font-semibold aria-[current=true]:text-ink"
						>
							{ref.name}
						</a>
					</li>
				{/each}
			</ul>
		{/each}
	</nav>
</details>
