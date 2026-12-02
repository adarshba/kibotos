<script lang="ts">
	import { afterNavigate, goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { api } from '#lib/api.ts';
	import { SEARCH_LIMIT } from '#lib/constants.ts';
	import type { User } from '#lib/types';

	let { user }: { user?: User } = $props();

	let open = $state(false);
	let menu: HTMLDetailsElement | undefined = $state();
	let summary: HTMLElement | undefined = $state();

	const query = $derived(page.route.id === '/search' ? (page.url.searchParams.get('q') ?? '') : '');

	const initial = $derived((user?.display_name || user?.username || '').charAt(0).toUpperCase());

	afterNavigate(() => (open = false));

	const signOut = async () => {
		await api.logout().catch(() => undefined);
		await goto(resolve('/'), { invalidateAll: true });
	};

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

		<form
			role="search"
			action={resolve('/search')}
			class="hidden max-w-xs flex-1 md:block"
			data-sveltekit-keepfocus
		>
			<label class="sr-only" for="masthead-search">Search</label>
			<input
				id="masthead-search"
				type="search"
				name="q"
				value={query}
				required
				maxlength={SEARCH_LIMIT}
				placeholder="Search"
				class="w-full rounded-md border border-on-masthead/30 bg-on-masthead/10 px-3 py-1.5 text-sm text-on-masthead placeholder:text-on-masthead/70 focus:bg-on-masthead/20"
			/>
		</form>

		<div class="flex items-center gap-4">
			<a
				href={resolve('/search')}
				class="rounded-sm font-semibold underline-offset-4 hover:underline md:hidden"
			>
				Search
			</a>
			<a
				href={resolve('/explore')}
				class="rounded-sm font-semibold underline-offset-4 hover:underline"
			>
				Explore
			</a>
			{#if user}
				<a
					href={resolve('/new')}
					class="flex items-center gap-1 rounded-sm font-semibold underline-offset-4 hover:underline"
					aria-label="New repository"
				>
					<svg viewBox="0 0 16 16" class="size-4" aria-hidden="true">
						<path
							d="M8 3v10M3 8h10"
							fill="none"
							stroke="currentColor"
							stroke-width="2"
							stroke-linecap="round"
						/>
					</svg>
					<span class="hidden sm:inline">New</span>
				</a>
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
							class="grid size-8 place-items-center rounded-full bg-accent font-display font-bold text-on-accent"
							aria-hidden="true"
						>
							{initial}
						</span>
						<span class="hidden sm:inline">{user.username}</span>
						<span class="sr-only sm:hidden">Account menu for {user.username}</span>
					</summary>
					<ul
						class="absolute right-0 z-10 mt-2 w-56 rounded-md border border-line bg-surface py-1 text-text shadow-lg"
					>
						<li class="border-b border-line px-4 py-2 text-sm text-muted">
							Signed in as <strong class="text-text">{user.display_name || user.username}</strong>
						</li>
						<li>
							<a href={resolve('/')} class="block px-4 py-2 hover:bg-band">Your repositories</a>
						</li>
						<li>
							<a href={resolve('/new')} class="block px-4 py-2 hover:bg-band">New repository</a>
						</li>
						<li>
							<a href={resolve('/orgs/new')} class="block px-4 py-2 hover:bg-band">
								New organization
							</a>
						</li>
						<li>
							<a href={resolve('/settings/profile')} class="block px-4 py-2 hover:bg-band">
								Settings
							</a>
						</li>
						{#if user.is_admin}
							<li class="border-t border-line">
								<a href={resolve('/admin/runners')} class="block px-4 py-2 hover:bg-band">
									Runners
								</a>
							</li>
							<li>
								<a href={resolve('/admin/imports')} class="block px-4 py-2 hover:bg-band">
									Imports
								</a>
							</li>
						{/if}
						<li class="border-t border-line">
							<button
								type="button"
								class="block w-full px-4 py-2 text-left hover:bg-band"
								onclick={signOut}
							>
								Sign out
							</button>
						</li>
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
		</div>
	</nav>
</header>
