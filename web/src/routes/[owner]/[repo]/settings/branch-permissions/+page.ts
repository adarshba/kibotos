import { api } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ parent, params }) => {
	await parent();
	const [restrictions, members] = await Promise.all([
		api.restrictions(params.owner, params.repo),
		api.members(params.owner, params.repo)
	]);
	return { restrictions, members };
};
