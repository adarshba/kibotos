import { api, ApiError } from '#lib/api.ts';
import type { Compare } from '#lib/types';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ parent, params, url }) => {
	const { repo, viewer } = await parent();
	const source = url.searchParams.get('source')?.trim() ?? '';
	const target = url.searchParams.get('target')?.trim() || repo.default_branch;
	const [refs, members] = await Promise.all([
		api.refs(params.owner, params.repo),
		viewer ? api.members(params.owner, params.repo) : []
	]);
	const outcome: { compare: Compare } | { problem: string } | undefined = source
		? await api
				.compare(params.owner, params.repo, source, target)
				.then((compare) => ({ compare }))
				.catch((caught: unknown) => {
					if (caught instanceof ApiError && (caught.status === 404 || caught.status === 422)) {
						return { problem: caught.message };
					}
					throw caught;
				})
		: undefined;
	return { source, target, refs, members, outcome };
};
