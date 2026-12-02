import { error, redirect } from '@sveltejs/kit';
import { atLeast, loginHref } from '#lib/api.ts';
import type { LayoutLoad } from './$types';

export const load: LayoutLoad = async ({ parent, url }) => {
	const { viewer, repo } = await parent();
	if (!viewer) redirect(307, loginHref(url));
	if (!atLeast(repo.role, 'maintainer')) {
		error(403, 'Only maintainers and owners can change this repository’s settings.');
	}
};
