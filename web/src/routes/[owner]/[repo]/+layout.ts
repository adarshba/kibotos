import { error } from '@sveltejs/kit';
import { repos } from '#lib/placeholder.ts';
import type { LayoutLoad } from './$types';

export const load: LayoutLoad = ({ params }) => {
	const repo = repos.find((repo) => repo.owner === params.owner && repo.name === params.repo);
	if (!repo) error(404, `There is no repository called ${params.owner}/${params.repo}.`);
	return { repo };
};
