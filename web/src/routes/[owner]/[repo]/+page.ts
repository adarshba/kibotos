import { api, ApiError } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ parent, params }) => {
	const { repo } = await parent();
	if (repo.empty) return { readme: null, missing: false };
	return api.contents(params.owner, params.repo).then(
		(contents) => ({ readme: contents.kind === 'tree' ? contents.readme : null, missing: false }),
		(caught: unknown) => {
			if (caught instanceof ApiError && caught.status === 404)
				return { readme: null, missing: true };
			throw caught;
		}
	);
};
