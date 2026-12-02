import { api, pageOf } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ parent, url }) => {
	const { viewer } = await parent();
	const page = pageOf(url);
	if (!viewer) return { page, repos: await api.repos(page), orgs: [] };
	const [repos, orgs] = await Promise.all([api.myRepos(page, url), api.myOrgs()]);
	return { page, repos, orgs };
};
