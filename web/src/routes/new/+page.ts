import { redirect } from '@sveltejs/kit';
import { loginHref } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ parent, url }) => {
	const { viewer } = await parent();
	if (!viewer) redirect(307, loginHref(url));
	return { viewer };
};
