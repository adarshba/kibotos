import { api } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ params }) => {
	const [activity, members] = await Promise.all([
		api.activity(params.owner, params.repo, params.number),
		api.members(params.owner, params.repo)
	]);
	return { items: activity.items, members };
};
