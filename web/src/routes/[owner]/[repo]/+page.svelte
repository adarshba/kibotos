<script lang="ts">
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import CopyButton from '#lib/components/CopyButton.svelte';
	import Readme from '#lib/components/Readme.svelte';
	import { httpLabel, relativeTime, remoteUrl } from '#lib/format.ts';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const repo = $derived(data.repo);

	const remotes = $derived([
		{
			remote: 'http',
			label: httpLabel(page.url),
			setup: '/settings/tokens',
			action: 'Create a token',
			hint: 'Use a personal access token as the password.'
		},
		{
			remote: 'ssh',
			label: 'SSH',
			setup: '/settings/keys',
			action: 'Manage SSH keys',
			hint: 'Git signs in with one of your SSH keys.'
		}
	] as const);

	const cloneUrl = $derived(remoteUrl('http', repo, page.url, data.meta.ssh_port));

	const commands = (url: string) => [
		{ label: 'Clone it', script: `git clone ${url}` },
		{
			label: 'Or push an existing repository',
			script: `git remote add origin ${url}\ngit push -u origin ${repo.default_branch}`
		}
	];
</script>

<div class="grid gap-8 lg:grid-cols-[minmax(0,1fr)_18rem]">
	<div class="flex min-w-0 flex-col gap-6">
		{#if repo.empty}
			<section class="panel" aria-labelledby="empty-heading">
				<h2 id="empty-heading" class="text-xl font-semibold">This repository is empty</h2>
				<p class="mt-1 text-muted">Push some commits to get started.</p>
			</section>
			{#each remotes as { remote, label, setup, action, hint } (remote)}
				<section class="panel" aria-labelledby="{remote}-heading">
					<h2 id="{remote}-heading" class="text-lg font-semibold">Over {label}</h2>
					<p class="mt-1 mb-4 text-sm text-muted">
						{hint}
						<a href={resolve(setup)} class="text-ink underline underline-offset-2">
							{action}
						</a>
					</p>
					{#each commands(remoteUrl(remote, repo, page.url, data.meta.ssh_port)) as command (command.label)}
						<h3 class="mt-4 mb-1 font-sans text-sm font-semibold">{command.label}</h3>
						<div class="flex items-stretch overflow-hidden rounded-md border border-line">
							<pre class="min-w-0 flex-1 overflow-x-auto bg-band px-3 py-2 font-mono text-sm"><code
									>{command.script}</code
								></pre>
							<CopyButton
								text={command.script}
								label="{command.label} over {label}"
								class="border-l"
							/>
						</div>
					{/each}
				</section>
			{/each}
		{:else}
			<section class="panel" aria-labelledby="clone-heading">
				<h2 id="clone-heading" class="mb-2 text-lg font-semibold">Clone this repository</h2>
				<div class="flex items-stretch overflow-hidden rounded-md border border-line">
					<pre class="min-w-0 flex-1 overflow-x-auto bg-band px-3 py-2 font-mono text-sm"><code
							>git clone {cloneUrl}</code
						></pre>
					<CopyButton text="git clone {cloneUrl}" label="clone command" class="border-l" />
				</div>
			</section>
			{#if data.readme}
				<Readme
					owner={repo.owner}
					repo={repo.name}
					ref={repo.default_branch}
					readme={data.readme}
				/>
			{:else if data.missing}
				<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
					The default branch <code class="font-mono">{repo.default_branch}</code> has no commits. Push
					it to see its files here.
				</p>
			{/if}
		{/if}
	</div>

	<aside class="text-sm" aria-labelledby="about-heading">
		<h2 id="about-heading" class="mb-2 text-base font-semibold">About</h2>
		<dl class="grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-2">
			<dt class="text-muted">Visibility</dt>
			<dd class="capitalize">{repo.visibility}</dd>
			<dt class="text-muted">Default branch</dt>
			<dd class="font-mono">{repo.default_branch}</dd>
			<dt class="text-muted">Created</dt>
			<dd><time datetime={repo.created_at}>{relativeTime(repo.created_at)}</time></dd>
			<dt class="text-muted">Updated</dt>
			<dd><time datetime={repo.updated_at}>{relativeTime(repo.updated_at)}</time></dd>
			<dt class="text-muted">Last push</dt>
			<dd>
				{#if repo.pushed_at}
					<time datetime={repo.pushed_at}>{relativeTime(repo.pushed_at)}</time>
				{:else}
					Never
				{/if}
			</dd>
			{#if repo.role}
				<dt class="text-muted">Your role</dt>
				<dd class="capitalize">{repo.role}</dd>
			{/if}
		</dl>
	</aside>
</div>
