<script lang="ts">
	import { goto, refreshAll } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { api, ApiError } from '#lib/api.ts';
	import Field from '#lib/components/Field.svelte';
	import Form from '#lib/components/Form.svelte';
	import { COLLABORATOR_ROLES } from '#lib/constants.ts';
	import type { TeamRole } from '#lib/types';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const org = $derived(data.org);
	const team = $derived(data.team);
	const owner = $derived(org.role === 'owner');

	let rename: { name: string; description: string } | undefined = $state();
	let member = $state('');
	let repo = $state('');
	let role: TeamRole = $state('developer');
	let removing: string | undefined = $state();
	let cancelled: string | undefined = $state();
	let deleting = $state(false);
	let kept = $state(false);
	const roles: Record<string, TeamRole> = {};

	const unknown = (field: string, message: string) => (caught: unknown) => {
		if (caught instanceof ApiError && caught.status === 404) {
			throw new ApiError(404, caught.code, message, field);
		}
		throw caught;
	};

	const save = async (change: { name: string; description: string }) => {
		const saved = await api.updateTeam(org.name, team.name, {
			name: change.name.trim(),
			description: change.description.trim()
		});
		rename = undefined;
		if (saved.name === team.name) await refreshAll();
		else await goto(resolve('/orgs/[org]/teams/[team]', { org: org.name, team: saved.name }));
	};

	const addMember = async () => {
		const username = member.trim();
		await api
			.addTeamMember(org.name, team.name, username)
			.catch(unknown('username', `There is no user called ${username}.`));
		member = '';
		await refreshAll();
	};

	const removeMember = async (username: string) => {
		await api.removeTeamMember(org.name, team.name, username);
		removing = undefined;
		await refreshAll();
	};

	const grant = async (name: string, chosen: TeamRole) => {
		await api
			.grantTeam(org.name, team.name, name, { role: chosen })
			.catch(unknown('repo', `${org.name} has no repository called ${name}.`));
		await refreshAll();
	};

	const addRepo = async () => {
		await grant(repo.trim(), role);
		repo = '';
	};

	const revoke = async (name: string) => {
		await api.revokeTeam(org.name, team.name, name);
		removing = undefined;
		await refreshAll();
	};

	const remove = async () => {
		await api.deleteTeam(org.name, team.name);
		await goto(resolve('/orgs/[org]/teams', { org: org.name }));
	};

	const roleLabel = (value: TeamRole) =>
		COLLABORATOR_ROLES.find((option) => option.role === value)?.label;
</script>

<svelte:head>
	<title>{team.name} – {org.name} – kibotos</title>
</svelte:head>

{#snippet confirm(key: string, label: string, hidden: string, run: () => Promise<unknown>)}
	<Form submit={run} class="flex flex-col items-start gap-2">
		{#snippet children(pending)}
			{#if removing === key}
				<div class="flex flex-wrap gap-2">
					<button
						type="submit"
						class="button button-danger py-1 text-sm"
						disabled={pending}
						{@attach (node: HTMLElement) => node.focus()}
					>
						{label}
					</button>
					<button
						type="button"
						class="button button-quiet py-1 text-sm"
						onclick={() => ([cancelled, removing] = [removing, undefined])}
					>
						Cancel
					</button>
				</div>
			{:else}
				<button
					type="button"
					class="button button-quiet py-1 text-sm"
					{@attach (node: HTMLElement) => {
						if (cancelled !== key) return;
						cancelled = undefined;
						node.focus();
					}}
					onclick={() => (removing = key)}
				>
					Remove<span class="sr-only"> {hidden}</span>
				</button>
			{/if}
		{/snippet}
	</Form>
{/snippet}

<div class="flex max-w-3xl flex-col gap-10">
	<nav aria-label="Breadcrumb" class="text-sm">
		<a href={resolve('/orgs/[org]/teams', { org: org.name })} class="text-ink hover:underline">
			Teams
		</a>
		<span class="text-muted" aria-hidden="true">/</span>
		<span aria-current="page">{team.name}</span>
	</nav>

	<section aria-labelledby="team-heading">
		{#if rename}
			{@const draft = rename}
			<Form submit={() => save(draft)} class="panel flex flex-col gap-4">
				{#snippet children(pending)}
					<h2 id="team-heading" class="text-xl font-semibold">Edit team</h2>
					<Field name="name" label="Team name">
						{#snippet children(field)}
							<input
								{...field}
								bind:value={draft.name}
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
					<Field name="description" label="Description">
						{#snippet children(field)}
							<input {...field} bind:value={draft.description} maxlength="500" class="input" />
						{/snippet}
					</Field>
					<div class="flex gap-2">
						<button type="submit" class="button py-1" disabled={pending}>
							{pending ? 'Saving…' : 'Save'}
						</button>
						<button
							type="button"
							class="button button-quiet py-1"
							onclick={() => (rename = undefined)}
						>
							Cancel
						</button>
					</div>
				{/snippet}
			</Form>
		{:else}
			<div class="flex flex-wrap items-start justify-between gap-3">
				<div class="min-w-0">
					<h2 id="team-heading" class="text-2xl font-semibold break-words">{team.name}</h2>
					{#if team.description}
						<p class="mt-1 break-words text-muted">{team.description}</p>
					{/if}
				</div>
				{#if owner}
					<button
						type="button"
						class="button button-quiet py-1 text-sm"
						onclick={() => (rename = { name: team.name, description: team.description })}
					>
						Edit team
					</button>
				{/if}
			</div>
		{/if}
	</section>

	<section aria-labelledby="team-members-heading">
		<h3 id="team-members-heading" class="mb-4 text-xl font-semibold">Members</h3>
		{#if team.members.length}
			<ul class="mb-4 divide-y divide-line rounded-md border border-line bg-surface">
				{#each team.members as person (person.username)}
					<li class="flex flex-col gap-3 px-4 py-3 sm:flex-row sm:items-center">
						<p class="min-w-0 flex-1 break-words">
							<a
								href={resolve('/[owner]', { owner: person.username })}
								class="rounded-sm font-semibold text-ink hover:underline"
							>
								{person.username}
							</a>
							{#if person.display_name}
								<span class="text-muted">{person.display_name}</span>
							{/if}
						</p>
						{#if owner}
							{@render confirm(
								`member:${person.username}`,
								`Remove ${person.username}`,
								person.username,
								() => removeMember(person.username)
							)}
						{/if}
					</li>
				{/each}
			</ul>
		{:else}
			<p class="mb-4 rounded-md border border-dashed border-line px-4 py-6 text-center text-muted">
				This team has no members.
			</p>
		{/if}
		{#if owner}
			<Form submit={addMember} class="panel flex flex-col gap-4">
				{#snippet children(pending)}
					<Field name="username" label="Add a member">
						{#snippet children(field)}
							<input
								{...field}
								bind:value={member}
								required
								placeholder="Username"
								autocomplete="off"
								autocapitalize="none"
								spellcheck="false"
								class="input"
							/>
						{/snippet}
					</Field>
					<button type="submit" class="button self-start" disabled={pending || !member.trim()}>
						{pending ? 'Adding…' : 'Add member'}
					</button>
				{/snippet}
			</Form>
		{/if}
	</section>

	<section aria-labelledby="team-repos-heading">
		<h3 id="team-repos-heading" class="mb-1 text-xl font-semibold">Repositories</h3>
		<p class="mb-4 text-muted">
			Every member of {team.name} gets this role on these repositories.
		</p>
		{#if team.repos.length}
			<ul class="mb-4 divide-y divide-line rounded-md border border-line bg-surface">
				{#each team.repos as grantee (grantee.name)}
					<li class="flex flex-col gap-3 px-4 py-3 sm:flex-row sm:items-center">
						<p class="min-w-0 flex-1 break-words">
							<a
								href={resolve('/[owner]/[repo]', { owner: org.name, repo: grantee.name })}
								class="rounded-sm font-semibold text-ink hover:underline"
							>
								<span class="font-normal text-muted">{org.name}/</span>{grantee.name}
							</a>
						</p>
						{#if owner}
							<div class="flex flex-wrap items-start gap-2">
								<Form
									submit={() => grant(grantee.name, roles[grantee.name] ?? grantee.role)}
									class="flex flex-col gap-1"
								>
									{#snippet children(pending)}
										<label class="sr-only" for="grant-{grantee.name}">
											Role on {grantee.name}
										</label>
										<select
											id="grant-{grantee.name}"
											class="input w-auto py-1 text-sm"
											value={grantee.role}
											disabled={pending}
											onchange={(event) => {
												const chosen = COLLABORATOR_ROLES.find(
													(option) => option.role === event.currentTarget.value
												);
												if (!chosen) return;
												roles[grantee.name] = chosen.role;
												event.currentTarget.form?.requestSubmit();
											}}
										>
											{#each COLLABORATOR_ROLES as option (option.role)}
												<option value={option.role}>{option.label}</option>
											{/each}
										</select>
									{/snippet}
								</Form>
								{@render confirm(
									`repo:${grantee.name}`,
									`Remove ${grantee.name}`,
									grantee.name,
									() => revoke(grantee.name)
								)}
							</div>
						{:else}
							<span class="badge self-start sm:self-center">{roleLabel(grantee.role)}</span>
						{/if}
					</li>
				{/each}
			</ul>
		{:else}
			<p class="mb-4 rounded-md border border-dashed border-line px-4 py-6 text-center text-muted">
				This team has no repositories.
			</p>
		{/if}
		{#if owner}
			<Form submit={addRepo} class="panel flex flex-col gap-4">
				{#snippet children(pending)}
					<h4 class="font-semibold">Give this team a repository</h4>
					<div class="grid gap-4 sm:grid-cols-[minmax(0,1fr)_12rem]">
						<Field name="repo" label="Repository">
							{#snippet children(field)}
								<input
									{...field}
									bind:value={repo}
									required
									list="org-repos"
									autocomplete="off"
									autocapitalize="none"
									spellcheck="false"
									class="input"
								/>
							{/snippet}
						</Field>
						<Field name="role" label="Role">
							{#snippet children(field)}
								<select {...field} bind:value={role} class="input">
									{#each COLLABORATOR_ROLES as option (option.role)}
										<option value={option.role}>{option.label}</option>
									{/each}
								</select>
							{/snippet}
						</Field>
					</div>
					<datalist id="org-repos">
						{#each data.repos as candidate (candidate.id)}
							<option value={candidate.name}></option>
						{/each}
					</datalist>
					<p class="text-sm text-muted">
						{COLLABORATOR_ROLES.find((option) => option.role === role)?.hint}
					</p>
					<button type="submit" class="button self-start" disabled={pending || !repo.trim()}>
						{pending ? 'Adding…' : 'Add repository'}
					</button>
				{/snippet}
			</Form>
		{/if}
	</section>

	{#if owner}
		<section aria-labelledby="delete-team-heading">
			<h3 id="delete-team-heading" class="mb-4 text-xl font-semibold text-danger">Delete team</h3>
			<Form submit={remove} class="panel flex flex-col gap-4 border-danger">
				{#snippet children(pending)}
					<p>
						Members of <strong>{team.name}</strong> lose the access this team gives them. Their own roles
						stay.
					</p>
					{#if deleting}
						<div class="flex flex-wrap gap-2">
							<button
								type="submit"
								class="button button-danger"
								disabled={pending}
								{@attach (node: HTMLElement) => node.focus()}
							>
								{pending ? 'Deleting…' : `Delete ${team.name}`}
							</button>
							<button
								type="button"
								class="button button-quiet"
								onclick={() => ([kept, deleting] = [true, false])}
							>
								Cancel
							</button>
						</div>
					{:else}
						<button
							type="button"
							class="button button-danger self-start"
							{@attach (node: HTMLElement) => {
								if (!kept) return;
								kept = false;
								node.focus();
							}}
							onclick={() => (deleting = true)}
						>
							Delete this team
						</button>
					{/if}
				{/snippet}
			</Form>
		</section>
	{/if}
</div>
