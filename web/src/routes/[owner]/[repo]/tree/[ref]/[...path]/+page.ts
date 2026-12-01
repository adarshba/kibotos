import { error } from '@sveltejs/kit';
import { api, ApiError } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ params }) => {
	const { owner, repo, ref, path } = params;
	const [refs, contents] = await Promise.all([
		api.refs(owner, repo),
		api.contents(owner, repo, ref, path).catch((caught: unknown) => {
			if (caught instanceof ApiError && (caught.status === 404 || caught.status === 422)) {
				const missingRef = caught.code === 'unknown_ref' || caught.field === 'ref';
				error(
					404,
					path && !missingRef
						? `There is no ${path} in ${ref}.`
						: `There is no branch, tag or commit called ${ref}.`
				);
			}
			throw caught;
		})
	]);
	return { ref, path, refs, contents };
};
