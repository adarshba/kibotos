<script lang="ts">
	import { api, ApiError, tidyMatcher } from '#lib/api.ts';
	import { formState, MATCHER_KINDS, MATCHER_LIMIT } from '#lib/constants.ts';
	import type { Matcher, MatcherKind, MatcherPreview } from '#lib/types';

	let {
		owner,
		repo,
		name,
		legend,
		matcher = $bindable()
	}: { owner: string; repo: string; name: string; legend: string; matcher: Matcher } = $props();

	const id = $props.id();
	const form = formState();

	$effect(() => form.claim(name));

	const failure = $derived(form.failure?.field === name ? form.failure : undefined);
	const choice = $derived(MATCHER_KINDS.find(({ kind }) => kind === matcher.kind));

	let kept = '';

	const choose = (kind: MatcherKind) => {
		if (matcher.kind !== 'any') kept = matcher.value;
		const value = matcher.kind === 'any' ? kept : matcher.value;
		matcher = kind === 'any' ? { kind } : { kind, value };
	};

	let preview: MatcherPreview | undefined = $state();
	let problem = $state('');

	$effect(() => {
		const wanted = tidyMatcher(matcher);
		if (wanted.kind !== 'any' && !wanted.value) {
			preview = undefined;
			problem = '';
			return;
		}
		let live = true;
		const timer = setTimeout(() => {
			api.previewMatcher(owner, repo, wanted).then(
				(found) => {
					if (!live) return;
					preview = found;
					problem = '';
				},
				(caught: unknown) => {
					if (!live) return;
					preview = undefined;
					problem =
						caught instanceof ApiError
							? caught.message
							: 'The preview failed. Keep typing to retry.';
				}
			);
		}, 300);
		return () => {
			live = false;
			clearTimeout(timer);
		};
	});

	const count = (total: number, one: string, many: string) =>
		`${total} ${total === 1 ? one : many}`;
</script>

<fieldset class="flex min-w-0 flex-col gap-2">
	<legend class="mb-1 font-semibold">{legend}</legend>
	<div class="grid gap-2 sm:grid-cols-[11rem_minmax(0,1fr)]">
		<label class="sr-only" for="{id}-kind">{legend}: match by</label>
		<select
			id="{id}-kind"
			class="input"
			value={matcher.kind}
			onchange={(event) => {
				const picked = MATCHER_KINDS.find(({ kind }) => kind === event.currentTarget.value);
				if (picked) choose(picked.kind);
			}}
		>
			{#each MATCHER_KINDS as option (option.kind)}
				<option value={option.kind}>{option.label}</option>
			{/each}
		</select>
		{#if matcher.kind !== 'any'}
			{@const current = matcher}
			<label class="sr-only" for="{id}-value">{legend}: {choice?.label}</label>
			<input
				id="{id}-value"
				{name}
				value={current.value}
				oninput={(event) => (matcher = { kind: current.kind, value: event.currentTarget.value })}
				required
				maxlength={MATCHER_LIMIT}
				autocomplete="off"
				autocapitalize="none"
				spellcheck="false"
				placeholder={current.kind === 'branch' ? 'main' : 'release/*'}
				aria-invalid={failure ? true : undefined}
				aria-describedby="{id}-hint{failure ? ` ${id}-error` : ''}"
				class="input font-mono"
			/>
		{/if}
	</div>
	<p id="{id}-hint" class="text-sm text-muted">{choice?.hint}</p>
	{#if failure}
		<p id="{id}-error" class="text-sm font-semibold text-danger">{failure.message}</p>
	{/if}
	<div class="text-sm" aria-live="polite">
		{#if problem}
			<p class="text-danger">{problem}</p>
		{:else if preview}
			{@const total = preview.branches.length + preview.tags.length}
			{#if total === 0}
				<p class="text-muted">Matches no branches or tags yet.</p>
			{:else}
				<p class="text-muted">
					Matches {count(preview.branches.length, 'branch', 'branches')}{preview.tags.length
						? ` and ${count(preview.tags.length, 'tag', 'tags')}`
						: ''}{preview.more ? ', and more' : ''}:
				</p>
				<ul class="mt-1 flex flex-wrap gap-1.5" aria-label="Matching refs">
					{#each preview.branches as branch (branch)}
						<li class="badge font-mono break-all">{branch}</li>
					{/each}
					{#each preview.tags as tag (tag)}
						<li class="badge font-mono break-all">
							<span class="sr-only">tag </span>{tag}<span aria-hidden="true"> (tag)</span>
						</li>
					{/each}
				</ul>
			{/if}
		{/if}
	</div>
</fieldset>
