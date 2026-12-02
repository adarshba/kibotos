<script lang="ts">
	import { refreshAll } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { api, ApiError } from '#lib/api.ts';
	import { REVIEW_STATES } from '#lib/constants.ts';
	import type { Member, Pull, ReviewState } from '#lib/types';

	let {
		owner,
		repo,
		pull,
		members,
		viewer
	}: {
		owner: string;
		repo: string;
		pull: Pull;
		members: Member[];
		viewer: string | undefined;
	} = $props();

	let pending = $state(false);
	let failure = $state('');

	const mine = $derived(
		pull.reviewers.find((reviewer) => reviewer.username === viewer)?.state ?? 'pending'
	);
	const names = $derived(pull.reviewers.map(({ username }) => username));
	const candidates = $derived([
		...new Set([
			...members.map(({ username }) => username).filter((name) => name !== pull.author),
			...names
		])
	]);

	const act = async (run: () => Promise<unknown>) => {
		pending = true;
		failure = '';
		try {
			await run();
			await refreshAll();
		} catch (caught) {
			failure = caught instanceof ApiError ? caught.message : 'Saving failed. Try again.';
			await refreshAll();
			if (!(caught instanceof ApiError)) throw caught;
		} finally {
			pending = false;
		}
	};

	const review = (state: ReviewState) =>
		act(() => api.review(owner, repo, pull.number, { state: mine === state ? 'pending' : state }));

	const toggle = (name: string, on: boolean) =>
		act(() =>
			api.updatePull(owner, repo, pull.number, {
				reviewers: on ? [...names, name] : names.filter((other) => other !== name)
			})
		);

	const heading = 'mb-2 font-sans text-sm font-semibold text-muted';
</script>

<section
	aria-labelledby="reviewers-heading"
	aria-busy={pending}
	class="flex flex-col gap-2 text-sm"
>
	<h2 id="reviewers-heading" class={heading}>Reviewers</h2>
	{#if failure}
		<p class="font-semibold text-danger" role="alert">{failure}</p>
	{/if}
	{#if pull.reviewers.length}
		<ul class="flex flex-col gap-2">
			{#each pull.reviewers as reviewer (reviewer.username)}
				<li class="flex flex-wrap items-center gap-x-2 gap-y-0.5">
					<a
						href={resolve('/[owner]', { owner: reviewer.username })}
						class="min-w-0 rounded-sm font-semibold break-all text-ink hover:underline"
					>
						{reviewer.username}
					</a>
					<span
						class={[
							'inline-flex items-center gap-1',
							reviewer.state === 'approved' && 'text-ok',
							reviewer.state === 'needs_work' && 'text-accent',
							reviewer.state === 'pending' && 'text-muted'
						]}
					>
						<svg viewBox="0 0 16 16" class="size-3.5" aria-hidden="true">
							{#if reviewer.state === 'approved'}
								<path d="m3 8.5 3 3 7-7" fill="none" stroke="currentColor" stroke-width="2" />
							{:else if reviewer.state === 'needs_work'}
								<path d="M8 3v6m0 3v1" fill="none" stroke="currentColor" stroke-width="2" />
							{:else}
								<circle cx="8" cy="8" r="5" fill="none" stroke="currentColor" stroke-width="1.5" />
							{/if}
						</svg>
						{REVIEW_STATES[reviewer.state]}
					</span>
					{#if reviewer.state === 'approved' && reviewer.commit_sha && reviewer.commit_sha !== pull.head_sha}
						<span class="w-full text-xs text-muted">
							Approved an older version ({reviewer.commit_sha.slice(0, 7)})
						</span>
					{/if}
				</li>
			{/each}
		</ul>
	{:else}
		<p class="text-muted">No one yet</p>
	{/if}

	{#if pull.can.edit && pull.state === 'open'}
		<details>
			<summary
				class="cursor-pointer list-none rounded-sm text-ink hover:underline [&::-webkit-details-marker]:hidden"
			>
				Edit reviewers
			</summary>
			{#if candidates.length}
				<fieldset
					class="mt-2 flex max-h-64 flex-col gap-1 overflow-y-auto rounded-md border border-line bg-surface p-2"
					disabled={pending}
				>
					<legend class="sr-only">Reviewers</legend>
					{#each candidates as name (name)}
						<label class="flex items-center gap-2 break-all">
							<input
								type="checkbox"
								checked={names.includes(name)}
								onchange={(event) => toggle(name, event.currentTarget.checked)}
							/>
							{name}
						</label>
					{/each}
				</fieldset>
			{:else}
				<p class="mt-2 text-muted">
					Add collaborators to this repository to ask them for a review.
				</p>
			{/if}
		</details>
	{/if}

	{#if pull.can.review}
		<div class="mt-2 flex flex-wrap gap-2" role="group" aria-label="Your review">
			<button
				type="button"
				class={[
					'button button-quiet flex-1 py-1 text-sm',
					mine === 'approved' && 'border-ok bg-ok text-surface hover:bg-ok'
				]}
				aria-pressed={mine === 'approved'}
				disabled={pending}
				onclick={() => review('approved')}
			>
				Approve
			</button>
			<button
				type="button"
				class={[
					'button button-quiet flex-1 py-1 text-sm',
					mine === 'needs_work' && 'border-accent bg-accent text-surface hover:bg-accent'
				]}
				aria-pressed={mine === 'needs_work'}
				disabled={pending}
				onclick={() => review('needs_work')}
			>
				Needs work
			</button>
		</div>
	{/if}
</section>
