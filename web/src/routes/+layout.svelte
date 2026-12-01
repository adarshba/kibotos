<script lang="ts">
	import '../app.css';
	import favicon from '#lib/assets/favicon.svg';
	import { page } from '$app/state';
	import Footer from '#lib/components/Footer.svelte';
	import Masthead from '#lib/components/Masthead.svelte';
	import { viewer } from '#lib/placeholder.ts';
	import type { LayoutProps } from './$types';

	let { children }: LayoutProps = $props();
</script>

<svelte:head>
	<link rel="icon" href={favicon} />
	<title>kibotos</title>
</svelte:head>

<div class="flex min-h-dvh flex-col">
	<Masthead user={page.route.id === '/login' ? undefined : viewer} />
	<main class="flex-1">
		{@render children()}
	</main>
	<Footer />
</div>
