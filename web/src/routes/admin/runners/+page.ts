import { error, redirect } from '@sveltejs/kit';
import { api, loginHref } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ parent, url }) => {
	const { viewer } = await parent();
	if (!viewer) redirect(307, loginHref(url));
	if (!viewer.is_admin) error(404, 'There is no page here.');
	return { runners: await api.runners(url) };
};
