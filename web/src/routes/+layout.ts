import { api } from '#lib/api.ts';
import type { LayoutLoad } from './$types';

export const ssr = false;

export const load: LayoutLoad = async ({ url }) => {
	// Reading the path reruns this load on every page change, so a session that ended
	// elsewhere clears the viewer before /login trusts it and bounces back to `next`.
	void url.pathname;
	return { viewer: await api.viewer().catch(() => undefined) };
};
