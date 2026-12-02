import { error } from '@sveltejs/kit';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ parent, params }) => {
	const { pipeline } = await parent();
	const job = pipeline.jobs.find(({ id }) => id === params.job);
	if (!job) error(404, `Pipeline #${pipeline.id} has no job ${params.job}.`);
	return { job };
};
