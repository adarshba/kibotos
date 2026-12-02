import { api } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ params }) => ({
	labels: await api.labels(params.owner, params.repo)
});
