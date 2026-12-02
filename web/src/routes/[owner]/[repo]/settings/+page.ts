import { api, atLeast } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ parent, params }) => {
	const { viewer, repo } = await parent();
	const [collaborators, memberships] = await Promise.all([
		api.collaborators(params.owner, params.repo),
		atLeast(repo.role, 'owner') ? api.myOrgs() : []
	]);
	const targets = [
		...(viewer ? [viewer.username] : []),
		...memberships.filter(({ role }) => atLeast(role, 'maintainer')).map(({ org }) => org.name)
	].filter((name) => name !== repo.owner);
	return { collaborators, targets };
};
