import { error } from '@sveltejs/kit';
import { api, ApiError } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ parent, params }) => {
	const { org } = await parent();
	const [team, repos] = await Promise.all([
		api.team(params.org, params.team),
		org.role === 'owner' ? api.repos(1, params.org) : []
	]).catch((caught: unknown) => {
		if (caught instanceof ApiError && caught.status === 404) {
			error(404, `There is no team called ${params.team} in ${params.org}.`);
		}
		throw caught;
	});
	return { team, repos };
};
