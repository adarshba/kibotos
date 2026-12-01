import { redirect } from '@sveltejs/kit';
import { api } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ parent }) => {
	const { viewer } = await parent();
	if (viewer) redirect(307, '/');
	return { meta: await api.meta() };
};
