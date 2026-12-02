import { error, redirect } from '@sveltejs/kit';
import { api, ApiError, issueHref, notFound } from '#lib/api.ts';
import type { LayoutLoad } from './$types';

export const load: LayoutLoad = async ({ depends, params }) => {
	depends('kibotos:pull');
	const { owner, repo: name, number } = params;
	const [pull, diff] = await Promise.all([
		api.pull(owner, name, number),
		api.pullDiff(owner, name, number)
	]).catch(async (caught: unknown) => {
		if (caught instanceof ApiError && caught.status === 404) {
			const issue = await api.issue(owner, name, number).catch(notFound);
			if (issue) redirect(307, issueHref(owner, name, number));
			error(404, `There is no pull request #${number} in ${owner}/${name}.`);
		}
		throw caught;
	});
	const branches =
		pull.state === 'open'
			? undefined
			: await api.refs(owner, name).then(
					({ branches }) => new Set(branches.map((branch) => branch.name)),
					() => undefined
				);
	return { pull, diff, branches };
};
