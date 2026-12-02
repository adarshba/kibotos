import { error } from '@sveltejs/kit';
import { api, ApiError, importQuery } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ depends, params, parent, url }) => {
	depends('kibotos:import');
	await parent();
	const query = importQuery(url);
	const detail = await api.importJob(params.id, query, url).catch((caught: unknown) => {
		if (caught instanceof ApiError && caught.status === 404) {
			error(404, `There is no import #${params.id}.`);
		}
		throw caught;
	});
	return { query, detail };
};
