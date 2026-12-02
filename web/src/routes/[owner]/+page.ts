import { error } from '@sveltejs/kit';
import { api, ApiError, pageOf } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ params, url }) => {
	const page = pageOf(url);
	const [owner, repos] = await Promise.all([
		api.owner(params.owner),
		api.repos(page, params.owner)
	]).catch((caught: unknown) => {
		if (caught instanceof ApiError && caught.status === 404) {
			error(404, `There is no user or organization called ${params.owner}.`);
		}
		throw caught;
	});
	return { page, owner, repos };
};
