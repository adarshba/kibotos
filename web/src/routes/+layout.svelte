<script lang="ts">
	import '../app.css';
	import favicon from '#lib/assets/favicon.svg';
	import Footer from '#lib/components/Footer.svelte';
	import Masthead from '#lib/components/Masthead.svelte';
	import type { LayoutProps } from './$types';

	let { data, children }: LayoutProps = $props();
</script>

<svelte:head>
	<link rel="icon" href={favicon} />
	<title>kibotos</title>
</svelte:head>

<div class="flex min-h-dvh flex-col">
	<a
		href="#main"
		class="sr-only rounded-md bg-surface px-4 py-2 font-semibold text-ink focus:not-sr-only focus:absolute focus:top-2 focus:left-2 focus:z-20"
	>
		Skip to content
	</a>
	<Masthead user={data.viewer} />
	<main id="main" tabindex="-1" class="flex-1 focus:outline-none">
		{@render children()}
	</main>
	<Footer />
</div>
