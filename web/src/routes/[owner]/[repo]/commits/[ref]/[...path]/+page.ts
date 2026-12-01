import { error } from '@sveltejs/kit';
import { api, ApiError, pageOf } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ parent, params, url }) => {
	const { owner, repo: name, ref, path } = params;
	const page = pageOf(url);
	const { repo } = await parent();
	const unborn = { ref, path, page, refs: null, commits: [], more: false, exists: false };
	if (repo.empty) return unborn;
	const [refs, log] = await Promise.all([
		api.refs(owner, name),
		api.commits(owner, name, ref, path, page).catch((caught: unknown) => {
			if (!(caught instanceof ApiError) || (caught.status !== 404 && caught.status !== 422))
				throw caught;
			if (caught.code === 'unknown_ref' && ref === repo.default_branch) return null;
			error(
				404,
				caught.field === 'path'
					? `There is no ${path} in ${ref}.`
					: `There is no branch, tag or commit called ${ref}.`
			);
		})
	]);
	if (!log) return unborn;
	return { ref, path, page, refs, ...log };
};
