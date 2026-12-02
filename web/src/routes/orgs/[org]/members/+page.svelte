<script lang="ts">
	import { goto, refreshAll } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { api, ApiError } from '#lib/api.ts';
	import Field from '#lib/components/Field.svelte';
	import Form from '#lib/components/Form.svelte';
	import { ORG_ROLES } from '#lib/constants.ts';
	import type { Role } from '#lib/types';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const org = $derived(data.org);
	const owner = $derived(org.role === 'owner');

	let invitee = $state('');
	let role: Role = $state('developer');
	let removing: string | undefined = $state();
	let cancelled: string | undefined = $state();
	const roles: Record<string, Role> = {};

	const setRole = async (username: string, chosen: Role) => {
		await api.setOrgMember(org.name, username, { role: chosen });
		await refreshAll();
	};

	const add = async () => {
		const username = invitee.trim();
		await setRole(username, role).catch((caught: unknown) => {
			if (caught instanceof ApiError && caught.status === 404) {
				throw new ApiError(404, caught.code, `There is no user called ${username}.`, 'username');
			}
			throw caught;
		});
		invitee = '';
	};

	const remove = async (username: string) => {
		await api.removeOrgMember(org.name, username);
		removing = undefined;
		if (username === data.viewer?.username) await goto(resolve('/'), { invalidateAll: true });
		else await refreshAll();
	};
</script>

<svelte:head>
	<title>Members – {org.name} – kibotos</title>
</svelte:head>

<div class="flex max-w-3xl flex-col gap-8">
	<section aria-labelledby="members-heading">
		<h2 id="members-heading" class="mb-1 text-xl font-semibold">Members</h2>
		<p class="mb-4 text-muted">
			A member’s role applies to every repository {org.name} owns.
		</p>
		{#if data.members.length}
			<ul class="divide-y divide-line rounded-md border border-line bg-surface">
				{#each data.members as member (member.username)}
					{@const self = member.username === data.viewer?.username}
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
							{#if self}<span class="badge ml-1">You</span>{/if}
						</p>
						<div class="flex flex-wrap items-start gap-2">
							{#if owner}
								<Form
									submit={() => setRole(member.username, roles[member.username] ?? member.role)}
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
												const chosen = ORG_ROLES.find(
													(option) => option.role === event.currentTarget.value
												);
												if (!chosen) return;
												roles[member.username] = chosen.role;
												event.currentTarget.form?.requestSubmit();
											}}
										>
											{#each ORG_ROLES as option (option.role)}
												<option value={option.role}>{option.label}</option>
											{/each}
										</select>
									{/snippet}
								</Form>
							{:else}
								<span class="badge self-center">
									{ORG_ROLES.find((option) => option.role === member.role)?.label}
								</span>
							{/if}
							{#if owner || self}
								{@const verb = self ? 'Leave' : 'Remove'}
								<Form
									submit={() => remove(member.username)}
									class="flex flex-col items-start gap-2"
								>
									{#snippet children(pending)}
										{#if removing === member.username}
											<div class="flex flex-wrap gap-2">
												<button
													type="submit"
													class="button button-danger py-1 text-sm"
													disabled={pending}
													{@attach (node: HTMLElement) => node.focus()}
												>
													{self ? `Leave ${org.name}` : `Remove ${member.username}`}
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
													if (cancelled !== member.username) return;
													cancelled = undefined;
													node.focus();
												}}
												onclick={() => (removing = member.username)}
											>
												{verb}<span class="sr-only"> {self ? org.name : member.username}</span>
											</button>
										{/if}
									{/snippet}
								</Form>
							{/if}
						</div>
					</li>
				{/each}
			</ul>
		{:else}
			<p class="rounded-md border border-dashed border-line px-4 py-10 text-center text-muted">
				{org.name} has no members.
			</p>
		{/if}
	</section>

	{#if owner}
		<section aria-labelledby="add-heading">
			<h2 id="add-heading" class="mb-4 text-xl font-semibold">Add a member</h2>
			<Form submit={add} class="panel flex flex-col gap-4">
				{#snippet children(pending)}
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
									{#each ORG_ROLES as option (option.role)}
										<option value={option.role}>{option.label}</option>
									{/each}
								</select>
							{/snippet}
						</Field>
					</div>
					<p class="text-sm text-muted">
						{ORG_ROLES.find((option) => option.role === role)?.hint}
					</p>
					<button type="submit" class="button self-start" disabled={pending || !invitee.trim()}>
						{pending ? 'Adding…' : 'Add member'}
					</button>
				{/snippet}
			</Form>
		</section>
	{/if}
</div>
