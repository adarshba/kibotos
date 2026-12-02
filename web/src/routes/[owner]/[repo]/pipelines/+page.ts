import { api, atLeast, pipelineQuery } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ depends, parent, params, url }) => {
	depends('kibotos:pipelines');
	const query = pipelineQuery(url);
	const { viewer, repo } = await parent();
	const writer = viewer !== undefined && atLeast(repo.role, 'developer') && !repo.empty;
	const [page, refs] = await Promise.all([
		api.pipelines(params.owner, params.repo, query),
		writer ? api.refs(params.owner, params.repo) : undefined
	]);
	return { query, page, branches: refs?.branches.map(({ name }) => name) };
};
