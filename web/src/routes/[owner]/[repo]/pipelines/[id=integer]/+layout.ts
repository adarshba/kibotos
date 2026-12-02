import { error } from '@sveltejs/kit';
import { api, ApiError } from '#lib/api.ts';
import type { LayoutLoad } from './$types';

export const load: LayoutLoad = async ({ depends, params }) => {
	depends('kibotos:pipeline');
	const pipeline = await api
		.pipeline(params.owner, params.repo, params.id)
		.catch((caught: unknown) => {
			if (caught instanceof ApiError && caught.status === 404) {
				error(404, `There is no pipeline #${params.id} in ${params.owner}/${params.repo}.`);
			}
			throw caught;
		});
	return { pipeline };
};
