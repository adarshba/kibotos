<script lang="ts">
	let submitted = $state(false);
</script>

<svelte:head>
	<title>Sign in – kibotos</title>
</svelte:head>

<div class="mx-auto max-w-sm px-4 py-12">
	<h1 class="mb-6 text-3xl font-bold">Sign in</h1>
	<form
		class="flex flex-col gap-4 rounded-md border border-line bg-surface p-6"
		onsubmit={(event) => {
			event.preventDefault();
			submitted = true;
		}}
	>
		<label class="flex flex-col gap-1">
			<span class="font-semibold">Username or email</span>
			<input
				name="login"
				autocomplete="username"
				required
				class="rounded-md border border-line bg-canvas px-3 py-2"
			/>
		</label>
		<label class="flex flex-col gap-1">
			<span class="font-semibold">Password</span>
			<input
				name="password"
				type="password"
				autocomplete="current-password"
				required
				class="rounded-md border border-line bg-canvas px-3 py-2"
			/>
		</label>
		<button
			type="submit"
			class="rounded-md bg-ink px-4 py-2 font-semibold text-surface hover:opacity-90"
		>
			Sign in
		</button>
		<p class="text-sm text-muted" role="status">
			{#if submitted}
				Sign-in isn’t connected yet. It starts working once the server API ships.
			{/if}
		</p>
	</form>
</div>
