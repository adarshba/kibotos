<script lang="ts">
	import type { Snippet } from 'svelte';
	import type { HTMLFormAttributes } from 'svelte/elements';
	import { SvelteSet } from 'svelte/reactivity';
	import { ApiError } from '#lib/api.ts';
	import { setFormState } from '#lib/constants.ts';
	import type { Failure } from '#lib/types';

	let {
		submit,
		children,
		...rest
	}: Omit<HTMLFormAttributes, 'children'> & {
		submit: () => Promise<unknown>;
		children: Snippet<[boolean]>;
	} = $props();

	let pending = $state(false);
	let failure: Failure | undefined = $state();
	const claimed = new SvelteSet<string>();

	setFormState({
		get failure() {
			return failure;
		},
		claim: (field) => {
			claimed.add(field);
			return () => claimed.delete(field);
		}
	});

	const onsubmit = async (event: SubmitEvent) => {
		event.preventDefault();
		if (pending) return;
		pending = true;
		failure = undefined;
		try {
			await submit();
		} catch (caught) {
			failure =
				caught instanceof ApiError ? caught : { message: 'Something went wrong. Try again.' };
			if (!(caught instanceof ApiError)) throw caught;
		} finally {
			pending = false;
		}
	};
</script>

<form {...rest} {onsubmit} aria-busy={pending}>
	{@render children(pending)}
	{#if failure && !(failure.field && claimed.has(failure.field))}
		<p class="text-sm font-semibold text-danger" role="alert">{failure.message}</p>
	{/if}
</form>
