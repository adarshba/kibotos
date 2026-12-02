import { api, ApiError, notFound, searchQuery } from '#lib/api.ts';
import type { PageLoad } from './$types';

const refused = (caught: unknown) => {
	if (caught instanceof ApiError && (caught.status === 422 || caught.status === 404)) return caught;
	throw caught;
};

export const load: PageLoad = async ({ url }) => {
	const query = searchQuery(url);
	if (!query.q) return { query };
	const [owner, name] = query.repo?.split('/') ?? [];
	const [found, repo] = await Promise.all([
		api.search(query).catch(refused),
		query.type === 'code' && owner && name ? api.repo(owner, name).catch(notFound) : undefined
	]);
	if (!(found instanceof ApiError)) return { query, result: found, repo };
	const failure =
		found.status === 404 ? `There is no repository ${query.repo} you can read.` : found.message;
	return { query, failure };
};
