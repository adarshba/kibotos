import { error } from '@sveltejs/kit';
import { api, ApiError } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ params }) => {
	const commit = await api
		.commit(params.owner, params.repo, params.sha)
		.catch((caught: unknown) => {
			if (caught instanceof ApiError && (caught.status === 404 || caught.status === 422)) {
				error(404, `There is no commit ${params.sha} in this repository.`);
			}
			throw caught;
		});
	return { commit };
};
