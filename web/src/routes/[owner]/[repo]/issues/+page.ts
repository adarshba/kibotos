import { api, issueQuery } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ params, url }) => {
	const query = issueQuery(url);
	const [page, labels, members, milestones] = await Promise.all([
		api.issues(params.owner, params.repo, query),
		api.labels(params.owner, params.repo),
		api.members(params.owner, params.repo),
		api.milestones(params.owner, params.repo, 'all')
	]);
	return { query, page, labels, members, milestones };
};
