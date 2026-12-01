<script lang="ts">
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
</script>

<svelte:head>
	<title>{page.status} – kibotos</title>
</svelte:head>

<div class="mx-auto max-w-6xl px-4 py-16 sm:px-6">
	<h1 class="text-4xl font-bold">{page.status}</h1>
	<p class="mt-2 text-lg">{page.error?.message}</p>
	<p class="mt-6">
		<a href={resolve('/')} class="text-ink underline underline-offset-2">Go to your repositories</a>
	</p>
</div>
