import { api } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ params, url }) => {
	const requested = url.searchParams.get('state');
	const state = requested === 'closed' || requested === 'all' ? requested : 'open';
	return { state, milestones: await api.milestones(params.owner, params.repo, state) };
};
