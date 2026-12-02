import { api, pullQuery } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ params, url }) => {
	const query = pullQuery(url);
	const [page, members] = await Promise.all([
		api.pulls(params.owner, params.repo, query),
		api.members(params.owner, params.repo)
	]);
	return { query, page, members };
};
