export type User = {
	username: string;
	name: string;
};

declare const trusted: unique symbol;

export type SafeHtml = string & { readonly [trusted]: true };

export type Visibility = 'public' | 'private';

export type Commit = {
	id: string;
	summary: string;
	author: string;
	committedAt: string;
};

export type Counts = {
	commits: number;
	branches: number;
	issues: number;
	pulls: number;
};

export type Repo = {
	owner: string;
	name: string;
	description: string;
	visibility: Visibility;
	defaultBranch: string;
	updatedAt: string;
	counts: Counts;
	lastCommit: Commit;
	readme: SafeHtml;
};

export type Section = {
	slug: string;
	label: string;
	count?: keyof Counts;
};

export type Health = 'checking' | 'up' | 'down';

export type Remote = 'https' | 'ssh';

export type Copy = 'idle' | 'copied' | 'failed';
