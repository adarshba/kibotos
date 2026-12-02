import { api, pageOf } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ parent, url }) => {
	await parent();
	const page = pageOf(url);
	const text = (key: string) => url.searchParams.get(key)?.trim() ?? '';
	return {
		page,
		list: await api.imports(page, url),
		rerun: { url: text('url'), project: text('project'), repo: text('repo') }
	};
};
