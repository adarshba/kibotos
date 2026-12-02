<script lang="ts">
	import { goto, refreshAll } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { api, ApiError, atLeast } from '#lib/api.ts';
	import Field from '#lib/components/Field.svelte';
	import Form from '#lib/components/Form.svelte';
	import VisibilityField from '#lib/components/VisibilityField.svelte';
	import { COLLABORATOR_ROLES, MAX_REQUIRED_APPROVALS } from '#lib/constants.ts';
	import type { CollaboratorRequest } from '#lib/types';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const repo = $derived(data.repo);

	let description = $derived(data.repo.description);
	let visibility = $derived(data.repo.visibility);
	let saved = $state(false);
	let confirmation = $state('');

	const save = async () => {
		saved = false;
		await api.updateRepo(repo.owner, repo.name, { description: description.trim(), visibility });
		await refreshAll();
		saved = true;
	};

	let checks = $derived({ ...data.repo.merge_checks });
	let checksSaved = $state(false);

	const saveChecks = async () => {
		checksSaved = false;
		await api.updateRepo(repo.owner, repo.name, { merge_checks: checks });
		await refreshAll();
		checksSaved = true;
	};

	let invitee = $state('');
	let role: CollaboratorRequest['role'] = $state('developer');
	let removing: string | undefined = $state();
	let cancelled: string | undefined = $state();
	const roles: Record<string, CollaboratorRequest['role']> = {};

	const collaborate = async (username: string, chosen: CollaboratorRequest['role']) => {
		await api.setCollaborator(repo.owner, repo.name, username, { role: chosen });
		await refreshAll();
	};

	const invite = async () => {
		const username = invitee.trim();
		await collaborate(username, role).catch((caught: unknown) => {
			if (caught instanceof ApiError && caught.status === 404) {
				throw new ApiError(404, caught.code, `There is no user called ${username}.`, 'username');
			}
			throw caught;
		});
		invitee = '';
	};

	const uninvite = async (username: string) => {
		await api.removeCollaborator(repo.owner, repo.name, username);
		removing = undefined;
		await refreshAll();
	};

	let target = $derived(data.targets[0] ?? '');
	let moving = $state('');

	const transfer = async () => {
		const to = target;
		const moved = await api
			.transferRepo(repo.owner, repo.name, { owner: to })
			.catch((caught: unknown) => {
				if (caught instanceof ApiError && caught.code === 'repo_exists') {
					throw new ApiError(
						caught.status,
						caught.code,
						`${to} already has a repository called ${repo.name}.`,
						'owner'
					);
				}
				throw caught;
			});
		await goto(resolve('/[owner]/[repo]', { owner: moved.owner, repo: moved.name }), {
			invalidateAll: true
		});
	};

	const remove = async () => {
		await api.deleteRepo(repo.owner, repo.name);
		await goto(resolve('/'), { invalidateAll: true });
	};
</script>

<svelte:head>
	<title>Settings – {repo.owner}/{repo.name} – kibotos</title>
</svelte:head>

<div class="flex max-w-2xl flex-col gap-10">
	<section aria-labelledby="general-heading">
		<h2 id="general-heading" class="mb-4 text-xl font-semibold">General</h2>
		<Form submit={save} class="panel flex flex-col gap-4">
			{#snippet children(pending)}
				<Field name="description" label="Description">
					{#snippet children(field)}
						<textarea {...field} bind:value={description} rows="3" maxlength="500" class="input"
						></textarea>
					{/snippet}
				</Field>
				<VisibilityField bind:value={visibility} />
				<div class="flex flex-wrap items-center gap-4">
					<button type="submit" class="button" disabled={pending}>
						{pending ? 'Saving…' : 'Save changes'}
					</button>
					<p role="status" class="text-sm text-ok">{saved ? 'Changes saved.' : ''}</p>
				</div>
			{/snippet}
		</Form>
	</section>

	<section aria-labelledby="checks-heading">
		<h2 id="checks-heading" class="mb-1 text-xl font-semibold">Merge checks</h2>
		<p class="mb-4 text-muted">
			A pull request merges only once these pass. Conflicts and drafts always block a merge.
		</p>
		<Form submit={saveChecks} class="panel flex flex-col gap-4">
			{#snippet children(pending)}
				<Field
					name="merge_checks"
					label="Required approvals"
					hint="From 0 to {MAX_REQUIRED_APPROVALS}. The author can’t approve their own pull request."
				>
					{#snippet children(field)}
						<input
							{...field}
							type="number"
							min="0"
							max={MAX_REQUIRED_APPROVALS}
							required
							bind:value={checks.required_approvals}
							class="input w-24"
						/>
					{/snippet}
				</Field>
				<label class="flex items-center gap-2">
					<input type="checkbox" bind:checked={checks.resolved_tasks} />
					Every task is resolved
				</label>
				<label class="flex items-center gap-2">
					<input type="checkbox" bind:checked={checks.no_needs_work} />
					No reviewer marked needs work
				</label>
				<div class="flex flex-col gap-1">
					<label class="flex items-center gap-2">
						<input
							type="checkbox"
							bind:checked={checks.passing_ci}
							aria-describedby="passing-ci-hint"
						/>
						Require a passing pipeline
					</label>
					<p id="passing-ci-hint" class="pl-6 text-sm text-muted">
						The newest pipeline on the pull request’s head commit must succeed, so the repository
						needs a <code class="font-mono">.kibotos-ci.yml</code> whose jobs run on that commit.
					</p>
				</div>
				<div class="flex flex-wrap items-center gap-4">
					<button type="submit" class="button" disabled={pending}>
						{pending ? 'Saving…' : 'Save merge checks'}
					</button>
					<p role="status" class="text-sm text-ok">{checksSaved ? 'Merge checks saved.' : ''}</p>
				</div>
			{/snippet}
		</Form>
	</section>

	<section aria-labelledby="collaborators-heading">
		<h2 id="collaborators-heading" class="mb-1 text-xl font-semibold">Collaborators</h2>
		<p class="mb-4 text-muted">
			People you add here can read this repository even while it is private, and can be assigned to
			its issues.
		</p>
		<ul class="mb-4 divide-y divide-line rounded-md border border-line bg-surface">
			{#each data.collaborators as member (member.username)}
				<li class="flex flex-col gap-3 px-4 py-3 sm:flex-row sm:items-center">
					<p class="min-w-0 flex-1 break-words">
						<a
							href={resolve('/[owner]', { owner: member.username })}
							class="rounded-sm font-semibold text-ink hover:underline"
						>
							{member.username}
						</a>
						{#if member.display_name}
							<span class="text-muted">{member.display_name}</span>
						{/if}
					</p>
					{#if member.role === 'owner'}
						<span class="badge self-start sm:self-center">Owner</span>
					{:else}
						<div class="flex flex-wrap items-start gap-2">
							<Form
								submit={() => collaborate(member.username, roles[member.username] ?? member.role)}
								class="flex flex-col gap-1"
							>
								{#snippet children(pending)}
									<label class="sr-only" for="role-{member.username}">
										Role of {member.username}
									</label>
									<select
										id="role-{member.username}"
										class="input w-auto py-1 text-sm"
										value={member.role}
										disabled={pending}
										onchange={(event) => {
											const chosen = COLLABORATOR_ROLES.find(
												(option) => option.role === event.currentTarget.value
											);
											if (!chosen) return;
											roles[member.username] = chosen.role;
											event.currentTarget.form?.requestSubmit();
										}}
									>
										{#each COLLABORATOR_ROLES as option (option.role)}
											<option value={option.role}>{option.label}</option>
										{/each}
									</select>
								{/snippet}
							</Form>
							<Form
								submit={() => uninvite(member.username)}
								class="flex flex-wrap items-center gap-2"
							>
								{#snippet children(pending)}
									{#if removing === member.username}
										<button
											type="submit"
											class="button button-danger py-1 text-sm"
											disabled={pending}
											{@attach (node: HTMLElement) => node.focus()}
										>
											Remove {member.username}
										</button>
										<button
											type="button"
											class="button button-quiet py-1 text-sm"
											onclick={() => ([cancelled, removing] = [removing, undefined])}
										>
											Cancel
										</button>
									{:else}
										<button
											type="button"
											class="button button-quiet py-1 text-sm"
											{@attach (node: HTMLElement) => {
												if (cancelled !== member.username) return;
												cancelled = undefined;
												node.focus();
											}}
											onclick={() => (removing = member.username)}
										>
											Remove<span class="sr-only"> {member.username}</span>
										</button>
									{/if}
								{/snippet}
							</Form>
						</div>
					{/if}
				</li>
			{:else}
				<li class="px-4 py-3 text-muted">This repository has no collaborators.</li>
			{/each}
		</ul>
		<Form submit={invite} class="panel flex flex-col gap-4">
			{#snippet children(pending)}
				<h3 class="font-sans font-semibold">Add a collaborator</h3>
				<div class="grid gap-4 sm:grid-cols-[minmax(0,1fr)_12rem]">
					<Field name="username" label="Username">
						{#snippet children(field)}
							<input
								{...field}
								bind:value={invitee}
								required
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
				<p class="text-sm text-muted">
					{COLLABORATOR_ROLES.find((option) => option.role === role)?.hint}
				</p>
				<button type="submit" class="button self-start" disabled={pending || !invitee.trim()}>
					{pending ? 'Adding…' : 'Add collaborator'}
				</button>
			{/snippet}
		</Form>
	</section>

	{#if atLeast(repo.role, 'owner')}
		<section aria-labelledby="transfer-heading">
			<h2 id="transfer-heading" class="mb-4 text-xl font-semibold text-danger">
				Transfer repository
			</h2>
			{#if data.targets.length}
				<Form submit={transfer} class="panel flex flex-col gap-4 border-danger">
					{#snippet children(pending)}
						<p>
							Moves <strong>{repo.owner}/{repo.name}</strong> to a new owner. Old URLs and clone remotes
							stop working, and team grants are dropped. Collaborators, issues and pull requests stay.
						</p>
						<Field
							name="owner"
							label="New owner"
							hint="You, or an organization where you are a maintainer or owner."
						>
							{#snippet children(field)}
								<select {...field} bind:value={target} class="input sm:w-72">
									{#each data.targets as candidate (candidate)}
										<option value={candidate}>{candidate}</option>
									{/each}
								</select>
							{/snippet}
						</Field>
						<Field name="transfer_confirmation" label="Type {repo.name} to transfer it">
							{#snippet children(field)}
								<input
									{...field}
									bind:value={moving}
									autocomplete="off"
									autocapitalize="none"
									spellcheck="false"
									class="input"
								/>
							{/snippet}
						</Field>
						<button
							type="submit"
							class="button button-danger self-start"
							disabled={pending || moving !== repo.name || !target}
						>
							{pending ? 'Transferring…' : `Transfer to ${target}`}
						</button>
					{/snippet}
				</Form>
			{:else}
				<p class="panel border-danger text-muted">
					You can transfer this repository to an organization where you are a maintainer or owner.
					You are not one in any organization yet.
				</p>
			{/if}
		</section>

		<section aria-labelledby="delete-heading">
			<h2 id="delete-heading" class="mb-4 text-xl font-semibold text-danger">Delete repository</h2>
			<Form submit={remove} class="panel flex flex-col gap-4 border-danger">
				{#snippet children(pending)}
					<p>
						This deletes <strong>{repo.owner}/{repo.name}</strong> and all of its git data. It can’t be
						undone.
					</p>
					<Field name="confirmation" label="Type {repo.name} to confirm">
						{#snippet children(field)}
							<input
								{...field}
								bind:value={confirmation}
								autocomplete="off"
								autocapitalize="none"
								spellcheck="false"
								class="input"
							/>
						{/snippet}
					</Field>
					<button
						type="submit"
						class="button button-danger self-start"
						disabled={pending || confirmation !== repo.name}
					>
						{pending ? 'Deleting…' : 'Delete this repository'}
					</button>
				{/snippet}
			</Form>
		</section>
	{/if}
</div>
