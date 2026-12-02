import { error } from '@sveltejs/kit';
import { api, notFound } from '#lib/api.ts';
import type { LayoutLoad } from './$types';

export const load: LayoutLoad = async ({ params }) => {
	const org = await api.owner(params.org).catch(notFound);
	if (org?.kind !== 'org') error(404, `There is no organization called ${params.org}.`);
	return { org };
};
