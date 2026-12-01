<script lang="ts">
	import { treeHref } from '#lib/api.ts';
	import Html from '#lib/components/Html.svelte';
	import type { Readme } from '#lib/types';

	let { owner, repo, ref, readme }: { owner: string; repo: string; ref: string; readme: Readme } =
		$props();
</script>

<section class="panel" aria-labelledby="readme-heading">
	<h2 id="readme-heading" class="mb-4 font-mono text-sm font-semibold">
		<a href={treeHref(owner, repo, ref, readme.path)} class="rounded-sm text-muted hover:underline">
			{readme.path.split('/').at(-1)}
		</a>
	</h2>
	<Html html={readme.html} class="readme min-w-0 break-words" />
</section>
