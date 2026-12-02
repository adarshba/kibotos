<script lang="ts">
	import { commitHref, pipelineHref, treeHref } from '#lib/api.ts';
	import CopyButton from '#lib/components/CopyButton.svelte';
	import DiffFile from '#lib/components/DiffFile.svelte';
	import DiffSummary from '#lib/components/DiffSummary.svelte';
	import PipelineStatus from '#lib/components/PipelineStatus.svelte';
	import { relativeTime } from '#lib/format.ts';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const { owner, name } = $derived(data.repo);
	const commit = $derived(data.commit);
	const diff = $derived(commit.diff);

	const people = $derived(
		commit.author.name === commit.committer.name &&
			commit.author.email === commit.committer.email &&
			commit.author.time === commit.committer.time
			? [{ role: 'Author', person: commit.author }]
			: [
					{ role: 'Author', person: commit.author },
					{ role: 'Committer', person: commit.committer }
				]
	);
</script>

<svelte:head>
	<title>{commit.subject || commit.short} · {commit.short} – {owner}/{name} – kibotos</title>
</svelte:head>

<article class="flex flex-col gap-6">
	<header class="panel">
		<div class="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
			<h2 class="min-w-0 text-xl font-semibold break-words">
				{commit.subject || 'No commit message'}
			</h2>
			<a href={treeHref(owner, name, commit.sha)} class="button button-quiet shrink-0 py-1 text-sm">
				Browse files<span class="sr-only"> at {commit.short}</span>
			</a>
		</div>
		{#if commit.body}
			<pre class="mt-3 font-sans text-sm break-words whitespace-pre-wrap">{commit.body}</pre>
		{/if}
		<dl
			class="mt-4 grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-2 border-t border-line pt-4 text-sm"
		>
			{#each people as { role, person } (role)}
				<dt class="text-muted">{role}</dt>
				<dd class="break-words">
					<span class="font-semibold">{person.name}</span>
					<span class="text-muted">&lt;{person.email}&gt;</span>
					<time datetime={person.time} title={person.time}>{relativeTime(person.time)}</time>
				</dd>
			{/each}
			<dt class="text-muted">Commit</dt>
			<dd class="flex min-w-0 items-center gap-2">
				<code class="min-w-0 truncate font-mono">{commit.sha}</code>
				<CopyButton text={commit.sha} label="full SHA" class="rounded-md border py-0.5" />
			</dd>
			<dt class="text-muted">{commit.parents.length === 1 ? 'Parent' : 'Parents'}</dt>
			<dd class="flex flex-wrap gap-x-3 font-mono">
				{#each commit.parents as parent (parent)}
					<a
						href={commitHref(owner, name, parent)}
						class="rounded-sm text-ink underline-offset-2 hover:underline"
					>
						{parent.slice(0, 7)}
					</a>
				{:else}
					<span class="font-sans text-muted">None, this is the first commit</span>
				{/each}
			</dd>
			{#if commit.pipeline}
				<dt class="text-muted">Pipeline</dt>
				<dd>
					<PipelineStatus
						status={commit.pipeline.status}
						href={pipelineHref(owner, name, commit.pipeline.id)}
						label="Pipeline #{commit.pipeline.id}"
					/>
				</dd>
			{/if}
		</dl>
	</header>

	<DiffSummary {diff} empty="This commit changes no files." />

	{#each diff.files as file, index (index)}
		<DiffFile {file} {index} />
	{/each}
</article>
