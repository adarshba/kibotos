import { redirect } from '@sveltejs/kit';
import { goto } from '$app/navigation';
import { resolve } from '$app/paths';
import { ERRORS, ROLES } from '#lib/constants.ts';
import type {
	BranchPage,
	CommitDetail,
	CommitPage,
	Contents,
	CreatedToken,
	ErrorBody,
	KeyRequest,
	LoginRequest,
	Meta,
	Method,
	PasswordRequest,
	ProfileRequest,
	Refs,
	Repo,
	RepoDetail,
	RepoRequest,
	RepoUpdateRequest,
	Role,
	SignupRequest,
	SshKey,
	TagPage,
	Token,
	TokenRequest,
	User
} from '#lib/types';

export class ApiError extends Error {
	readonly status: number;
	readonly code: string;
	readonly field?: string;

	constructor(status: number, code: string, message: string, field?: string) {
		super(message);
		this.status = status;
		this.code = code;
		this.field = field;
	}
}

export const safeNext = (next: string | null) =>
	next?.startsWith('/') && !next.startsWith('//') && !next.startsWith('/\\') ? next : '/';

type Origin = Pick<URL, 'pathname' | 'search'>;

export const loginHref = ({ pathname, search }: Origin) =>
	resolve(`/login?next=${encodeURIComponent(pathname + search)}`);

const refParams = (owner: string, repo: string, ref: string, path: string) => ({
	owner,
	repo,
	ref: encodeURIComponent(ref),
	path: path.split('/').map(encodeURIComponent).join('/')
});

export const treeHref = (owner: string, repo: string, ref: string, path = '') =>
	resolve('/[owner]/[repo]/tree/[ref]/[...path]', refParams(owner, repo, ref, path));

export const commitsHref = (owner: string, repo: string, ref: string, path = '') =>
	resolve('/[owner]/[repo]/commits/[ref]/[...path]', refParams(owner, repo, ref, path));

export const commitHref = (owner: string, repo: string, sha: string) =>
	resolve('/[owner]/[repo]/commit/[sha]', { owner, repo, sha });

const qualified = (name: string) => name.startsWith('refs/heads/') || name.startsWith('refs/tags/');

export const branchRev = (name: string) => (qualified(name) ? `refs/heads/${name}` : name);

export const refChoices = ({ branches, tags }: Refs, current: string) => {
	const branchNames = new Set(branches.map(({ name }) => name));
	const choose = (
		kind: 'Branch' | 'Tag',
		refs: Refs['tags'],
		shadowed: (name: string) => boolean
	) =>
		refs.map(({ name }) => {
			const full = `refs/${kind === 'Branch' ? 'heads' : 'tags'}/${name}`;
			return { kind, name, full, rev: shadowed(name) || qualified(name) ? full : name };
		});
	const choices = {
		branches: choose('Branch', branches, () => false),
		tags: choose('Tag', tags, (name) => branchNames.has(name))
	};
	const selected = [...choices.branches, ...choices.tags].find(
		({ rev, full }) => current === rev || current === full
	);
	return { ...choices, selected };
};

export const pageOf = (url: URL) =>
	Math.max(1, Math.trunc(Number(url.searchParams.get('page'))) || 1);

export const atLeast = (role: Role | null, min: Role) =>
	role !== null && ROLES.indexOf(role) >= ROLES.indexOf(min);

const isErrorBody = (body: unknown): body is ErrorBody => {
	if (typeof body !== 'object' || body === null || !('error' in body)) return false;
	const { error } = body;
	return (
		typeof error === 'object' &&
		error !== null &&
		'code' in error &&
		typeof error.code === 'string' &&
		'message' in error &&
		typeof error.message === 'string'
	);
};

const waitMessage = (retryAfter: string | null) => {
	const minutes = Math.ceil(Number(retryAfter) / 60);
	return Number.isFinite(minutes) && minutes > 0
		? `Too many attempts. Try again in ${minutes} minute${minutes === 1 ? '' : 's'}.`
		: 'Too many attempts. Try again later.';
};

const failure = async (response: Response) => {
	const body: unknown = await response.json().catch(() => undefined);
	if (!isErrorBody(body)) {
		return new ApiError(
			response.status,
			'internal',
			`The server failed with status ${response.status}. Try again.`
		);
	}
	const { code, message, field } = body.error;
	const known = ERRORS[code];
	return new ApiError(
		response.status,
		code,
		code === 'rate_limited'
			? waitMessage(response.headers.get('retry-after'))
			: (known?.message ?? message),
		typeof field === 'string' ? field : known?.field
	);
};

const call = async (method: Method, path: string, body?: object) => {
	const headers = new Headers({ accept: 'application/json' });
	if (method !== 'GET') headers.set('x-kibotos-csrf', '1');
	if (body) headers.set('content-type', 'application/json');
	const response = await fetch(`/api/v1${path}`, {
		method,
		headers,
		body: body && JSON.stringify(body)
	}).catch(() => {
		throw new ApiError(
			0,
			'network',
			'Can’t reach the server. Check your connection and try again.'
		);
	});
	if (response.ok) return response;
	throw await failure(response);
};

const read = async <T>(response: Response) => {
	const body: unknown = await response.json();
	return body as T;
};

const signedOut = (caught: unknown) => caught instanceof ApiError && caught.status === 401;

const get = <T>(path: string, from: Origin) =>
	call('GET', path).then(read<T>, (caught: unknown) => {
		if (signedOut(caught)) redirect(307, loginHref(from));
		throw caught;
	});

const send = (method: Method, path: string, body?: object) =>
	call(method, path, body).catch(async (caught: unknown) => {
		if (signedOut(caught)) await goto(loginHref(location), { invalidateAll: true });
		throw caught;
	});

const done = () => undefined;

const repoPath = (owner: string, name: string) =>
	`/repos/${encodeURIComponent(owner)}/${encodeURIComponent(name)}`;

export const rawHref = (owner: string, name: string, commit: string, path: string) =>
	`/api/v1${repoPath(owner, name)}/raw?${new URLSearchParams({ ref: commit, path })}`;

export const api = {
	meta: () => call('GET', '/meta').then(read<Meta>),
	viewer: () => call('GET', '/user').then(read<User>),
	signup: (body: SignupRequest) => call('POST', '/auth/signup', body).then(read<User>),
	login: (body: LoginRequest) => call('POST', '/auth/login', body).then(read<User>),
	logout: () => send('POST', '/auth/logout').then(done),
	updateProfile: (body: ProfileRequest) => send('PATCH', '/user', body).then(read<User>),
	changePassword: (body: PasswordRequest) => send('PUT', '/user/password', body).then(done),
	signOutEverywhere: () => send('DELETE', '/user/sessions').then(done),
	tokens: (from: Origin) => get<Token[]>('/user/tokens', from),
	createToken: (body: TokenRequest) => send('POST', '/user/tokens', body).then(read<CreatedToken>),
	revokeToken: (id: number) => send('DELETE', `/user/tokens/${id}`).then(done),
	keys: (from: Origin) => get<SshKey[]>('/user/keys', from),
	addKey: (body: KeyRequest) => send('POST', '/user/keys', body).then(read<SshKey>),
	removeKey: (id: number) => send('DELETE', `/user/keys/${id}`).then(done),
	myRepos: (page: number, from: Origin) => get<Repo[]>(`/user/repos?page=${page}`, from),
	repos: (page: number) => call('GET', `/repos?page=${page}`).then(read<Repo[]>),
	createRepo: (body: RepoRequest) => send('POST', '/repos', body).then(read<RepoDetail>),
	repo: (owner: string, name: string) => call('GET', repoPath(owner, name)).then(read<RepoDetail>),
	updateRepo: (owner: string, name: string, body: RepoUpdateRequest) =>
		send('PATCH', repoPath(owner, name), body).then(read<RepoDetail>),
	deleteRepo: (owner: string, name: string) => send('DELETE', repoPath(owner, name)).then(done),
	refs: (owner: string, name: string) =>
		call('GET', `${repoPath(owner, name)}/refs`).then(read<Refs>),
	contents: (owner: string, name: string, ref?: string, path = '') =>
		call(
			'GET',
			`${repoPath(owner, name)}/contents?${new URLSearchParams(ref === undefined ? { path } : { ref, path })}`
		).then(read<Contents>),
	commits: (owner: string, name: string, ref: string, path: string, page: number) =>
		call(
			'GET',
			`${repoPath(owner, name)}/commits?${new URLSearchParams({ ref, ...(path && { path }), page: String(page) })}`
		).then(read<CommitPage>),
	commit: (owner: string, name: string, sha: string) =>
		call('GET', `${repoPath(owner, name)}/commits/${encodeURIComponent(sha)}`).then(
			read<CommitDetail>
		),
	branches: (owner: string, name: string, page: number) =>
		call('GET', `${repoPath(owner, name)}/branches?page=${page}`).then(read<BranchPage>),
	tags: (owner: string, name: string, page: number) =>
		call('GET', `${repoPath(owner, name)}/tags?page=${page}`).then(read<TagPage>)
};
