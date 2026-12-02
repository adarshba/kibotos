import { error } from '@sveltejs/kit';
import { api, ApiError } from '#lib/api.ts';
import type { LayoutLoad } from './$types';

export const load: LayoutLoad = async ({ params, url }) => {
	// Reading the path reruns this load on every page change, so counts and emptiness
	// follow pushes and new issues made since the repository was opened.
	void url.pathname;
	const [repo, meta] = await Promise.all([
		api.repo(params.owner, params.repo).catch((caught: unknown) => {
			if (caught instanceof ApiError && caught.status === 404) {
				error(404, `There is no repository called ${params.owner}/${params.repo}.`);
			}
			throw caught;
		}),
		api.meta()
	]);
	return { repo, meta };
};
