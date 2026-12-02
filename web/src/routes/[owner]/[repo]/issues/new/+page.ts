import { redirect } from '@sveltejs/kit';
import { api, atLeast, loginHref } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ parent, params, url }) => {
	const { viewer, repo } = await parent();
	if (!viewer) redirect(307, loginHref(url));
	if (!atLeast(repo.role, 'developer'))
		return { triage: false, labels: [], members: [], milestones: [] };
	const [labels, members, milestones] = await Promise.all([
		api.labels(params.owner, params.repo),
		api.members(params.owner, params.repo),
		api.milestones(params.owner, params.repo, 'open')
	]);
	return { triage: true, labels, members, milestones };
};
