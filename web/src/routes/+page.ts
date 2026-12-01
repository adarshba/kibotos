import { api, pageOf } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ parent, url }) => {
	const { viewer } = await parent();
	const page = pageOf(url);
	return { page, repos: await (viewer ? api.myRepos(page, url) : api.repos(page)) };
};
