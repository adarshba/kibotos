import { api, pageOf } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ parent, params, url }) => {
	const page = pageOf(url);
	const { repo } = await parent();
	if (repo.empty) return { page, branches: [], more: false };
	return { page, ...(await api.branches(params.owner, params.repo, page)) };
};
