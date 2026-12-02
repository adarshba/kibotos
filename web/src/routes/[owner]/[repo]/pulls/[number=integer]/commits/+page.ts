import { api, pageOf } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ params, url }) => {
	const page = pageOf(url);
	return { page, ...(await api.pullCommits(params.owner, params.repo, params.number, page)) };
};
