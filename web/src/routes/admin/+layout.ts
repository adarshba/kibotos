import { error, redirect } from '@sveltejs/kit';
import { loginHref } from '#lib/api.ts';
import type { LayoutLoad } from './$types';

export const load: LayoutLoad = async ({ parent, url }) => {
	const { viewer } = await parent();
	if (!viewer) redirect(307, loginHref(url));
	if (!viewer.is_admin) error(404, 'There is no page here.');
	return { viewer };
};
