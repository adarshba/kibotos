import { redirect } from '@sveltejs/kit';
import { api, atLeast, loginHref } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ parent, url }) => {
	const { viewer } = await parent();
	if (!viewer) redirect(307, loginHref(url));
	const orgs = (await api.myOrgs())
		.filter(({ role }) => atLeast(role, 'maintainer'))
		.map(({ org }) => org.name);
	const owners = [viewer.username, ...orgs];
	const wanted = url.searchParams.get('owner');
	return { viewer, owners, owner: owners.find((name) => name === wanted) ?? viewer.username };
};
