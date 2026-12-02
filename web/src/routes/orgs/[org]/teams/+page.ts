import { api, notFound } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ params }) => ({
	teams: await api.teams(params.org).catch(notFound)
});
