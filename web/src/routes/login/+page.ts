import { redirect } from '@sveltejs/kit';
import { api, safeNext } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ parent, url }) => {
	const { viewer } = await parent();
	const next = safeNext(url.searchParams.get('next'));
	if (viewer) redirect(307, next);
	return { next, meta: await api.meta().catch(() => undefined) };
};
