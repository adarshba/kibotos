import { error, redirect } from '@sveltejs/kit';
import { api, atLeast, loginHref } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ parent, params, url }) => {
	const { viewer, repo } = await parent();
	if (!viewer) redirect(307, loginHref(url));
	if (!atLeast(repo.role, 'maintainer')) {
		error(403, 'Only maintainers and owners can change this repository’s settings.');
	}
	return { members: await api.members(params.owner, params.repo) };
};
