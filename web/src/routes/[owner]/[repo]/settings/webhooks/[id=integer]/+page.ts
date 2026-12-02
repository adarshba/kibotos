import { error } from '@sveltejs/kit';
import { api, notFound, pageOf } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ depends, parent, params, url }) => {
	depends('kibotos:deliveries');
	await parent();
	const page = pageOf(url);
	const [hooks, deliveries] = await Promise.all([
		api.hooks(params.owner, params.repo),
		api.deliveries(params.owner, params.repo, params.id, page).catch(notFound)
	]);
	const hook = hooks.find(({ id }) => id === params.id);
	if (!hook || !deliveries) error(404, `There is no webhook #${params.id} on this repository.`);
	return { hook, deliveries, page };
};
