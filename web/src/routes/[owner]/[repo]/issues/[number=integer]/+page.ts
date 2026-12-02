import { error } from '@sveltejs/kit';
import { api, ApiError, atLeast } from '#lib/api.ts';
import type { TimelineItem } from '#lib/types';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ parent, params }) => {
	const { owner, repo: name, number } = params;
	const items: TimelineItem[] = [];
	const timeline = async (page: number): Promise<TimelineItem[]> => {
		const { items: chunk, more } = await api.timeline(owner, name, number, page);
		items.push(...chunk);
		return more ? timeline(page + 1) : items;
	};
	const { repo } = await parent();
	const triage = atLeast(repo.role, 'developer');
	const [issue, activity, labels, members, milestones] = await Promise.all([
		api.issue(owner, name, number),
		timeline(1),
		triage ? api.labels(owner, name) : [],
		triage ? api.members(owner, name) : [],
		triage ? api.milestones(owner, name, 'open') : []
	]).catch((caught: unknown) => {
		if (caught instanceof ApiError && caught.status === 404) {
			error(404, `There is no issue #${number} in ${owner}/${name}.`);
		}
		throw caught;
	});
	return { issue, items: activity, labels, members, milestones };
};
