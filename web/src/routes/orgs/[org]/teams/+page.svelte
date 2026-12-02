<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { api } from '#lib/api.ts';
	import Field from '#lib/components/Field.svelte';
	import Form from '#lib/components/Form.svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const org = $derived(data.org);

	let name = $state('');
	let description = $state('');

	const create = async () => {
		const team = await api.createTeam(org.name, {
			name: name.trim(),
			description: description.trim() || undefined
		});
		await goto(resolve('/orgs/[org]/teams/[team]', { org: org.name, team: team.name }));
	};
</script>

<svelte:head>
	<title>Teams – {org.name} – kibotos</title>
</svelte:head>

<div class="flex max-w-3xl flex-col gap-8">
	<section aria-labelledby="teams-heading">
		<h2 id="teams-heading" class="mb-1 text-xl font-semibold">Teams</h2>
		<p class="mb-4 text-muted">
			A team gives its members a role on chosen repositories. Members of a team don’t need to be
			members of {org.name}.
		</p>
		{#if !data.teams}
			<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
				Only members of {org.name} and its teams can see its teams.
			</p>
		{:else if data.teams.length}
			<ul class="divide-y divide-line rounded-md border border-line bg-surface">
				{#each data.teams as team (team.name)}
					<li class="flex flex-col gap-1 px-4 py-3 sm:flex-row sm:items-start sm:justify-between">
						<div class="min-w-0">
							<a
								href={resolve('/orgs/[org]/teams/[team]', { org: org.name, team: team.name })}
								class="rounded-sm font-semibold break-words text-ink hover:underline"
							>
								{team.name}
							</a>
							{#if team.description}
								<p class="break-words text-muted">{team.description}</p>
							{/if}
						</div>
						<p class="shrink-0 text-sm text-muted">
							{team.members}
							{team.members === 1 ? 'member' : 'members'} ·
							{team.repos}
							{team.repos === 1 ? 'repository' : 'repositories'}
						</p>
					</li>
				{/each}
			</ul>
		{:else}
			<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
				{org.name} has no teams yet.
			</p>
		{/if}
	</section>

	{#if org.role === 'owner'}
		<section aria-labelledby="create-heading">
			<h2 id="create-heading" class="mb-4 text-xl font-semibold">New team</h2>
			<Form submit={create} class="panel flex flex-col gap-4">
				{#snippet children(pending)}
					<Field name="name" label="Team name">
						{#snippet children(field)}
							<input
								{...field}
								bind:value={name}
								required
								maxlength="63"
								pattern="[a-z0-9][a-z0-9._\-]*"
								autocomplete="off"
								autocapitalize="none"
								spellcheck="false"
								class="input"
							/>
						{/snippet}
					</Field>
					<Field name="description" label="Description (optional)">
						{#snippet children(field)}
							<input {...field} bind:value={description} maxlength="500" class="input" />
						{/snippet}
					</Field>
					<button type="submit" class="button self-start" disabled={pending || !name.trim()}>
						{pending ? 'Creating…' : 'Create team'}
					</button>
				{/snippet}
			</Form>
		</section>
	{/if}
</div>
