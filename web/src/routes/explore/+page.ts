import { api, pageOf } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ url }) => {
	const page = pageOf(url);
	return { page, repos: await api.repos(page) };
};
