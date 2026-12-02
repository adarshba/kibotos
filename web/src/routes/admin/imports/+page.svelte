<script lang="ts">
	import { goto } from '$app/navigation';
	import { api, importHref, rerunHref } from '#lib/api.ts';
	import Field from '#lib/components/Field.svelte';
	import Form from '#lib/components/Form.svelte';
	import ImportBadge from '#lib/components/ImportBadge.svelte';
	import Pager from '#lib/components/Pager.svelte';
	import { relativeTime, starter } from '#lib/format.ts';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	let url = $derived(data.rerun.url);
	let project = $derived(data.rerun.project);
	let repo = $derived(data.rerun.repo);
	let token = $state('');

	const rerun = $derived(Boolean(data.rerun.url && data.rerun.project));

	const start = async () => {
		try {
			const job = await api.createImport({
				url: url.trim(),
				token: token.trim(),
				project: project.trim(),
				...(repo.trim() && { repo: repo.trim() })
			});
			await goto(importHref(job.id));
		} finally {
			token = '';
		}
	};

	const host = (address: string) => URL.parse(address)?.host ?? address;
</script>

<svelte:head>
	<title>Imports – kibotos</title>
</svelte:head>

<div class="flex flex-col gap-10">
	<section aria-labelledby="new-import" class="scroll-mt-4">
		<h2 id="new-import" class="mb-1 text-2xl font-bold">Import from Bitbucket</h2>
		<p class="mb-4 text-muted">
			Bring a Bitbucket Data Center project over as an organization: its repositories with every
			branch and tag, pull requests with their comments, tasks and approvals, branch permissions and
			default reviewers. Bitbucket users are matched to kibotos accounts by email, then by username.
			Running an import again updates what changed and never duplicates.
		</p>

		<Form submit={start} class="panel flex flex-col gap-4" autocomplete="off">
			{#snippet children(pending)}
				<Field
					name="url"
					label="Bitbucket URL"
					hint="The address you open Bitbucket at. HTTPS, or HTTP only on this machine."
				>
					{#snippet children(field)}
						<input
							{...field}
							type="url"
							bind:value={url}
							required
							maxlength="2048"
							placeholder="https://bitbucket.example.com"
							autocapitalize="none"
							spellcheck="false"
							class="input"
						/>
					{/snippet}
				</Field>
				<Field
					name="token"
					label="Access token"
					hint="An HTTP access token that can read the project. With repository admin, kibotos also copies branch permissions and merge checks. kibotos keeps it in memory for this import only."
				>
					{#snippet children(field)}
						<input
							{...field}
							type="password"
							bind:value={token}
							required
							maxlength="4096"
							autocomplete="off"
							class="input font-mono"
							{@attach (node: HTMLInputElement) => {
								if (rerun) node.focus();
							}}
						/>
					{/snippet}
				</Field>
				<div class="grid gap-4 sm:grid-cols-2">
					<Field
						name="project"
						label="Project key"
						hint="Like PRJ. Personal projects can’t be imported."
					>
						{#snippet children(field)}
							<input
								{...field}
								bind:value={project}
								required
								maxlength="128"
								pattern="[A-Za-z][A-Za-z0-9_]*"
								autocapitalize="characters"
								spellcheck="false"
								class="input font-mono"
							/>
						{/snippet}
					</Field>
					<Field
						name="repo"
						label="Repository (optional)"
						hint="Its slug. Leave empty to import every repository."
					>
						{#snippet children(field)}
							<input
								{...field}
								bind:value={repo}
								maxlength="128"
								autocapitalize="none"
								spellcheck="false"
								class="input font-mono"
							/>
						{/snippet}
					</Field>
				</div>
				<button
					type="submit"
					class="button self-start"
					disabled={pending || !url.trim() || !token.trim() || !project.trim()}
				>
					{pending ? 'Checking Bitbucket…' : 'Start import'}
				</button>
			{/snippet}
		</Form>
	</section>

	<section aria-labelledby="list-heading">
		<h3 id="list-heading" class="mb-4 text-xl font-semibold">Imports</h3>
		{#if data.list.imports.length}
			<ul
				aria-label="Imports"
				class="divide-y divide-line rounded-md border border-line bg-surface"
			>
				{#each data.list.imports as job (job.id)}
					<li class="flex flex-col gap-3 px-4 py-4 sm:flex-row sm:items-start sm:justify-between">
						<div class="min-w-0">
							<p class="flex flex-wrap items-center gap-2">
								<ImportBadge status={job.status} />
								<a
									href={importHref(job.id)}
									class="rounded-sm font-mono font-semibold break-all text-ink hover:underline"
								>
									{job.repo ? `${job.project}/${job.repo}` : job.project}
								</a>
								<span class="text-sm break-all text-muted">from {host(job.url)}</span>
							</p>
							<p class="mt-1 text-sm text-muted">
								Started
								<time datetime={job.created_at}>{relativeTime(job.created_at)}</time>
								{starter(job)}
								·
								{#if job.status === 'running'}
									{job.progress.done} of {job.progress.total} items
								{:else if job.finished_at}
									finished
									<time datetime={job.finished_at}>{relativeTime(job.finished_at)}</time>
								{/if}
							</p>
						</div>
						{#if job.status !== 'running'}
							<a href={rerunHref(job)} class="button button-quiet shrink-0 self-start py-1">
								Run again<span class="sr-only">
									: {job.repo ? `${job.project}/${job.repo}` : job.project}
								</span>
							</a>
						{/if}
					</li>
				{/each}
			</ul>
			<Pager current={data.page} more={data.list.more} />
		{:else}
			<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
				No imports yet.
			</p>
		{/if}
	</section>
</div>
