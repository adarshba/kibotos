<script lang="ts">
	import { afterNavigate } from '$app/navigation';
	import { resolve } from '$app/paths';
	import type { User } from '#lib/types';

	let { user }: { user?: User } = $props();

	let open = $state(false);
	let menu: HTMLDetailsElement | undefined = $state();
	let summary: HTMLElement | undefined = $state();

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

<header class="bg-masthead text-on-masthead [&_:focus-visible]:outline-accent">
	<nav class="mx-auto flex h-14 max-w-6xl items-center justify-between gap-4 px-4 sm:px-6">
		<a
			href={resolve('/')}
			class="flex items-center gap-2 rounded-sm font-display text-xl font-bold"
		>
			<svg viewBox="0 0 32 32" class="size-6" aria-hidden="true">
				<path
					d="M10 4v24M10 20c0-6 12-6 12-12"
					fill="none"
					stroke="currentColor"
					stroke-width="3"
				/>
				<circle cx="22" cy="8" r="4" class="fill-accent" />
			</svg>
			kibotos
		</a>

		{#if user}
			<details
				class="relative"
				bind:open
				bind:this={menu}
				onfocusout={(event) => {
					if (
						event.relatedTarget instanceof Node &&
						!event.currentTarget.contains(event.relatedTarget)
					)
						open = false;
				}}
			>
				<summary
					bind:this={summary}
					class="flex cursor-pointer list-none items-center gap-2 rounded-sm py-1 [&::-webkit-details-marker]:hidden"
				>
					<span
						class="grid size-8 place-items-center rounded-full bg-accent font-display font-bold text-masthead"
						aria-hidden="true"
					>
						{user.name.charAt(0)}
					</span>
					<span class="hidden sm:inline">{user.username}</span>
					<span class="sr-only sm:hidden">Account menu for {user.username}</span>
				</summary>
				<ul
					class="absolute right-0 z-10 mt-2 w-52 rounded-md border border-line bg-surface py-1 text-text shadow-lg"
				>
					<li class="border-b border-line px-4 py-2 text-sm text-muted">
						Signed in as <strong class="text-text">{user.name}</strong>
					</li>
					<li>
						<a href={resolve('/')} class="block px-4 py-2 hover:bg-band">Your repositories</a>
					</li>
					<li><a href={resolve('/login')} class="block px-4 py-2 hover:bg-band">Sign out</a></li>
				</ul>
			</details>
		{:else}
			<a
				href={resolve('/login')}
				class="rounded-sm font-semibold underline-offset-4 hover:underline"
			>
				Sign in
			</a>
		{/if}
	</nav>
</header>
