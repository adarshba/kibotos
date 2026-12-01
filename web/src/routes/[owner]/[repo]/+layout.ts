import { error } from '@sveltejs/kit';
import { api, ApiError } from '#lib/api.ts';
import type { LayoutLoad } from './$types';

export const load: LayoutLoad = async ({ params }) => {
	const repo = await api.repo(params.owner, params.repo).catch((caught: unknown) => {
		if (caught instanceof ApiError && caught.status === 404) {
			error(404, `There is no repository called ${params.owner}/${params.repo}.`);
		}
		throw caught;
	});
	return { repo };
};
