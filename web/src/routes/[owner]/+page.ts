import { error } from '@sveltejs/kit';
import { api, ApiError, pageOf } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ params, url }) => {
	const page = pageOf(url);
	const [profile, repos] = await Promise.all([
		api.profile(params.owner),
		api.repos(page, params.owner)
	]).catch((caught: unknown) => {
		if (caught instanceof ApiError && caught.status === 404) {
			error(404, `There is no user called ${params.owner}.`);
		}
		throw caught;
	});
	return { page, profile, repos };
};
