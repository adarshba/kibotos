import { error, redirect } from '@sveltejs/kit';
import { loginHref } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ parent, url }) => {
	const { viewer, org } = await parent();
	if (!viewer) redirect(307, loginHref(url));
	if (org.role !== 'owner') error(403, 'Only owners can change this organization’s settings.');
};
