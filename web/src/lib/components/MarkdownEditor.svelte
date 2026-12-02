<script lang="ts">
	import { api, ApiError } from '#lib/api.ts';
	import Html from '#lib/components/Html.svelte';
	import type { FieldProps, SafeHtml } from '#lib/types';

	let {
		value = $bindable(),
		field,
		owner,
		repo,
		rows = 6,
		required = false
	}: {
		value: string;
		field: FieldProps;
		owner: string;
		repo: string;
		rows?: number;
		required?: boolean;
	} = $props();

	type Mode = 'write' | 'preview';

	let mode: Mode = $state('write');
	let preview: { text: string; html: SafeHtml } | undefined = $state();
	let failure = $state('');
	const blank = $derived(!value.trim());

	const modes = [
		{ mode: 'write', label: 'Write' },
		{ mode: 'preview', label: 'Preview' }
	] as const satisfies readonly { mode: Mode; label: string }[];

	const show = async (next: Mode) => {
		mode = next;
		if (next === 'write' || blank || preview?.text === value) return;
		failure = '';
		const text = value;
		try {
			preview = { text, html: (await api.markdown(owner, repo, { text })).html };
		} catch (caught) {
			failure = caught instanceof ApiError ? caught.message : 'The preview failed. Try again.';
			if (!(caught instanceof ApiError)) throw caught;
		}
	};

	const step = (event: KeyboardEvent) => {
		if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
		event.preventDefault();
		const next = mode === 'write' ? 'preview' : 'write';
		void show(next);
		document.getElementById(`${field.id}-${next}-tab`)?.focus();
	};
</script>

<div class="overflow-hidden rounded-md border border-line bg-canvas">
	<div role="tablist" aria-label="Editor" class="flex border-b border-line bg-surface text-sm">
		{#each modes as option (option.mode)}
			<button
				type="button"
				role="tab"
				id="{field.id}-{option.mode}-tab"
				aria-selected={mode === option.mode}
				aria-controls="{field.id}-{option.mode}"
				tabindex={mode === option.mode ? 0 : -1}
				class="border-b-2 border-transparent px-3 py-1.5 text-muted hover:text-ink aria-selected:border-accent aria-selected:font-semibold aria-selected:text-ink"
				onclick={() => show(option.mode)}
				onkeydown={step}
			>
				{option.label}
			</button>
		{/each}
	</div>
	<div
		id="{field.id}-write"
		role="tabpanel"
		aria-labelledby="{field.id}-write-tab"
		hidden={mode !== 'write'}
	>
		<textarea
			{...field}
			bind:value
			{rows}
			{required}
			maxlength="65536"
			class="block w-full min-w-0 resize-y bg-canvas px-3 py-2 font-mono text-sm"></textarea>
	</div>
	<div
		id="{field.id}-preview"
		role="tabpanel"
		aria-labelledby="{field.id}-preview-tab"
		aria-busy={mode === 'preview' && !blank && preview?.text !== value && !failure}
		hidden={mode !== 'preview'}
		class="min-h-24 bg-surface px-3 py-2"
	>
		{#if blank}
			<p class="text-sm text-muted">Nothing to preview.</p>
		{:else if failure}
			<p class="text-sm font-semibold text-danger" role="alert">{failure}</p>
		{:else if preview?.text !== value}
			<p class="text-sm text-muted">Rendering…</p>
		{:else if preview.html}
			<Html html={preview.html} class="readme min-w-0 break-words" />
		{:else}
			<p class="text-sm text-muted">Nothing to preview.</p>
		{/if}
	</div>
</div>
<p class="text-xs text-muted">
	Markdown is supported. <code class="font-mono">#3</code> links issue or pull request 3 and
	<code class="font-mono">@name</code> links a person.
</p>
