<script lang="ts">
	import { refreshAll } from '$app/navigation';
	import { api, ApiError } from '#lib/api.ts';
	import Field from '#lib/components/Field.svelte';
	import Form from '#lib/components/Form.svelte';
	import { STRATEGIES } from '#lib/constants.ts';
	import type { Check, Pull, Strategy } from '#lib/types';

	let {
		owner,
		repo,
		pull,
		onmerged
	}: { owner: string; repo: string; pull: Pull; onmerged: (note: string | null) => void } =
		$props();

	type Message = Exclude<Strategy, 'fast_forward'>;

	let strategy: Strategy = $state('merge');
	let deleteSource = $state(false);
	let edited: Partial<Record<Message, string>> = $state({});

	const defaults = $derived({
		merge: `Merge pull request #${pull.number} from ${pull.source}\n\n${pull.title}`,
		squash: `${pull.title} (#${pull.number})\n\n${pull.body}`.trimEnd()
	});

	const message = (chosen: Message) => edited[chosen] ?? defaults[chosen];

	const ready = $derived(pull.checks.every(({ passed }) => passed));

	const plural = (count: number, noun: string) => `${count} ${noun}${count === 1 ? '' : 's'}`;

	const describe = ({ kind, passed, have, need, reviewers }: Check) => {
		switch (kind) {
			case 'approvals':
				return `${have ?? 0} of ${plural(need ?? 0, 'required approval')}`;
			case 'tasks':
				return passed ? 'Every task is resolved' : `${plural(have ?? 0, 'open task')}`;
			case 'needs_work':
				return passed
					? 'No reviewer marked needs work'
					: `${plural(have ?? 0, 'reviewer')} marked needs work`;
			case 'conflicts':
				if (pull.mergeability?.status === 'unrelated')
					return `No history in common with ${pull.target}`;
				return passed ? `No conflicts with ${pull.target}` : `Conflicts with ${pull.target}`;
			case 'draft':
				return passed ? 'Ready for review' : 'Still a draft';
			case 'default_reviewers': {
				const names = reviewers.length ? `: ${reviewers.join(', ')}` : '';
				return `${have ?? 0} of ${plural(need ?? 0, 'default reviewer')} approved${names}`;
			}
			case 'read_only':
				return `${pull.target} is read-only for you`;
		}
	};

	const merge = async () => {
		try {
			const { note } = await api.merge(owner, repo, pull.number, {
				strategy,
				head: pull.head_sha,
				...(strategy !== 'fast_forward' && { message: message(strategy) }),
				...(deleteSource && { delete_source: true })
			});
			onmerged(note);
		} catch (caught) {
			if (caught instanceof ApiError && caught.status === 409) await refreshAll();
			throw caught;
		}
		await refreshAll();
	};
</script>

<section aria-labelledby="merge-heading" class="panel flex flex-col gap-4">
	<h2 id="merge-heading" class="text-lg font-semibold">Merge checks</h2>

	<ul class="flex flex-col gap-1.5" aria-label="Merge checks">
		{#each pull.checks as check, index (index)}
			<li class="flex items-center gap-2">
				<span
					class={[
						'grid size-5 shrink-0 place-items-center rounded-full text-surface',
						check.passed ? 'bg-ok' : 'bg-danger'
					]}
				>
					<svg viewBox="0 0 16 16" class="size-3" aria-hidden="true">
						<path
							d={check.passed ? 'm3.5 8.5 3 3 6-7' : 'm4.5 4.5 7 7m0-7-7 7'}
							fill="none"
							stroke="currentColor"
							stroke-width="2.25"
						/>
					</svg>
					<span class="sr-only">{check.passed ? 'Passed:' : 'Failed:'}</span>
				</span>
				<span class={check.passed ? 'text-text' : 'font-semibold text-danger'}>
					{describe(check)}
				</span>
			</li>
		{/each}
	</ul>

	{#if pull.mergeability?.status === 'conflicted'}
		<div class="rounded-md border border-danger px-3 py-2 text-sm" role="note">
			<p class="font-semibold text-danger">
				These files conflict with {pull.target}. Resolve them on {pull.source} and push again.
			</p>
			<ul class="mt-1 list-disc pl-5 font-mono break-all">
				{#each pull.mergeability.conflicts as path (path)}
					<li>{path}</li>
				{/each}
			</ul>
		</div>
	{/if}

	{#if pull.can.merge}
		<Form submit={merge} class="flex flex-col gap-4 border-t border-line pt-4">
			{#snippet children(pending)}
				<fieldset class="flex flex-col gap-2">
					<legend class="mb-1 font-semibold">Strategy</legend>
					{#each STRATEGIES as option (option.strategy)}
						<label class="flex items-start gap-2">
							<input
								type="radio"
								name="strategy"
								value={option.strategy}
								bind:group={strategy}
								class="mt-1"
							/>
							<span>
								<span class="font-semibold">{option.label}</span>
								<span class="block text-sm text-muted">
									{option.hint}
									{#if option.strategy === 'fast_forward' && !pull.mergeability?.fast_forward}
										Not possible now: {pull.target} has commits that {pull.source} lacks.
									{/if}
								</span>
							</span>
						</label>
					{/each}
				</fieldset>
				{#if strategy !== 'fast_forward'}
					{@const chosen = strategy}
					<Field name="message" label="Commit message">
						{#snippet children(field)}
							<textarea
								{...field}
								bind:value={() => message(chosen), (value) => (edited[chosen] = value)}
								rows="4"
								required
								maxlength="65536"
								class="input font-mono text-sm"></textarea>
						{/snippet}
					</Field>
				{/if}
				<label class="flex items-center gap-2">
					<input type="checkbox" bind:checked={deleteSource} />
					Delete source branch <span class="font-mono break-all">{pull.source}</span> after merging
				</label>
				<button type="submit" class="button self-start" disabled={pending || !ready}>
					{pending ? 'Merging…' : 'Merge'}
				</button>
				{#if !ready}
					<p class="text-sm text-muted">Merge is available once every check passes.</p>
				{/if}
			{/snippet}
		</Form>
	{/if}
</section>
