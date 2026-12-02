<script lang="ts">
	import { goto } from '$app/navigation';
	import { api, pipelineHref, pipelinesHref, poll } from '#lib/api.ts';
	import Form from '#lib/components/Form.svelte';
	import Pager from '#lib/components/Pager.svelte';
	import PipelineList from '#lib/components/PipelineList.svelte';
	import { JOB_STATES, PIPELINE_POLL_MS } from '#lib/constants.ts';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const { owner, name } = $derived(data.repo);
	const pipelines = $derived(data.page.pipelines);
	const running = $derived(pipelines.some(({ status }) => !JOB_STATES[status].finished));

	// Via the string: every poll brings new data, and deriving from data resets the pick.
	const defaultBranch = $derived(data.repo.default_branch);
	let branch = $derived(defaultBranch);

	$effect(() => {
		if (!running) return;
		const { query, page } = data;
		return poll(
			() => api.pipelines(owner, name, query),
			page,
			'kibotos:pipelines',
			PIPELINE_POLL_MS
		);
	});

	const run = async () => {
		const pipeline = await api.runPipeline(owner, name, { branch });
		await goto(pipelineHref(owner, name, pipeline.id));
	};
</script>

<svelte:head>
	<title>Pipelines – {owner}/{name} – kibotos</title>
</svelte:head>

<div class="mb-6 flex flex-wrap items-start justify-between gap-3">
	<h2 class="text-xl font-semibold">Pipelines</h2>
	{#if data.branches?.length}
		<Form submit={run} class="flex flex-col items-end gap-1">
			{#snippet children(pending)}
				<div class="flex flex-wrap items-center gap-2">
					<label for="run-branch" class="text-sm font-semibold">Branch</label>
					<select id="run-branch" bind:value={branch} class="input w-auto max-w-48 py-1 text-sm">
						{#each data.branches ?? [] as option (option)}
							<option value={option}>{option}</option>
						{/each}
					</select>
					<button type="submit" class="button py-1.5" disabled={pending}>
						{pending ? 'Starting…' : 'Run pipeline'}
					</button>
				</div>
			{/snippet}
		</Form>
	{/if}
</div>

{#if data.query.ref}
	<p class="mb-4 flex flex-wrap items-center gap-2 text-sm text-muted">
		Pipelines on <code class="rounded-sm bg-band px-1.5 font-mono text-text">{data.query.ref}</code>
		<a href={pipelinesHref(owner, name)} class="text-ink underline underline-offset-2">
			Show every pipeline
		</a>
	</p>
{/if}

{#if pipelines.length}
	<PipelineList {owner} repo={name} {pipelines} />
{:else if data.query.page > 1}
	<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
		There are no more pipelines.
	</p>
{:else}
	<div class="rounded-md border border-dashed border-line px-4 py-12 text-center">
		<p class="font-display text-lg font-semibold text-ink">No pipelines yet</p>
		<p class="mx-auto mt-1 max-w-prose text-muted">
			Add a <code class="font-mono text-text">.kibotos-ci.yml</code> to the repository and each push runs
			its jobs. A job names a container image and the script to run in it.
		</p>
		<pre
			class="mx-auto mt-4 max-w-sm overflow-x-auto rounded-md bg-band p-4 text-left font-mono text-sm">jobs:
  test:
    image: alpine:3.22
    script: [make test]</pre>
	</div>
{/if}
<Pager current={data.query.page} more={data.page.more} />
