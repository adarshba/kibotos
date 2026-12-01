import { api, pageOf } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ parent, params, url }) => {
	const page = pageOf(url);
	const { repo } = await parent();
	if (repo.empty) return { page, tags: [], more: false };
	return { page, ...(await api.tags(params.owner, params.repo, page)) };
};
