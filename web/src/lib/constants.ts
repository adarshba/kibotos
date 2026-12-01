import type { Section } from '#lib/types';

export const SECTIONS = [
	{ slug: 'files', label: 'Files' },
	{ slug: 'commits', label: 'Commits', count: 'commits' },
	{ slug: 'branches', label: 'Branches', count: 'branches' },
	{ slug: 'issues', label: 'Issues', count: 'issues' },
	{ slug: 'pulls', label: 'Pull requests', count: 'pulls' },
	{ slug: 'ci', label: 'CI' },
	{ slug: 'settings', label: 'Settings' }
] as const satisfies readonly Section[];

export const SSH_PORT = 2222;

export const SOURCE_URL = 'https://github.com/adarshba/kibotos';
