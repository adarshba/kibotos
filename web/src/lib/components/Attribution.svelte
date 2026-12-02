<script lang="ts">
	import { resolve } from '$app/paths';
	import type { ResolvedPathname } from '$app/types';

	let {
		name,
		external = null,
		href = (owner) => resolve('/[owner]', { owner }),
		plain = false,
		deleted = 'A deleted user',
		class: classes = 'font-semibold text-ink'
	}: {
		name: string | null;
		external?: string | null;
		href?: (name: string) => ResolvedPathname;
		plain?: boolean;
		deleted?: string;
		class?: string;
	} = $props();
</script>

{#if name && !plain}
	{@const link = href(name)}
	<a href={link} class="rounded-sm hover:underline {classes}">{name}</a>
{:else if name}
	<span class={classes}>{name}</span>
{:else if external}
	<span title="No kibotos account matches this Bitbucket user">
		<span class={classes}>{external}</span> on Bitbucket
	</span>
{:else}
	<span class={classes}>{deleted}</span>
{/if}
