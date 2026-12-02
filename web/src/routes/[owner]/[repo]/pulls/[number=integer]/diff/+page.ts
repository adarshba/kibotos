import { api } from '#lib/api.ts';
import type { PullComment } from '#lib/types';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ params }) => {
	const { items } = await api.activity(params.owner, params.repo, params.number);
	return {
		threads: items.flatMap((item): PullComment[] =>
			item.kind === 'comment' && item.anchor ? [item] : []
		)
	};
};
