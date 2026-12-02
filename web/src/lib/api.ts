import { redirect } from '@sveltejs/kit';
import { goto, invalidate, refreshAll } from '$app/navigation';
import { resolve } from '$app/paths';
import {
	ERRORS,
	IMPORT_ITEM_STATES,
	ISSUE_SEARCH_LIMIT,
	JOB_STATES,
	LOG_PAGE,
	ROLES,
	SEARCH_LIMIT,
	SEARCH_TYPES
} from '#lib/constants.ts';
import type {
	Activity,
	BranchPage,
	CollaboratorRequest,
	CommentRequest,
	CommitDetail,
	CommitPage,
	Compare,
	Contents,
	CreatedRunner,
	CreatedToken,
	CreatedWebhook,
	Delivery,
	DeliveryPage,
	DeliverySummary,
	DeployKey,
	DeployKeyRequest,
	Diff,
	ErrorBody,
	GrantRequest,
	ImportDetail,
	ImportItemTarget,
	ImportJob,
	ImportPage,
	ImportQuery,
	ImportRequest,
	Issue,
	IssuePage,
	IssueQuery,
	IssueRequest,
	IssueUpdateRequest,
	JobStatus,
	KeyRequest,
	Label,
	LabelRequest,
	LabelUpdateRequest,
	LogChunk,
	LoginRequest,
	LogPage,
	MarkdownRequest,
	Matcher,
	MatcherPreview,
	Member,
	Membership,
	MergedPull,
	MergeRequest,
	Meta,
	Method,
	Milestone,
	MilestoneRequest,
	MilestoneState,
	MilestoneUpdateRequest,
	NoteActions,
	OpenApiDocument,
	Org,
	OrgRequest,
	OrgUpdateRequest,
	Owner,
	PasswordRequest,
	Pipeline,
	PipelinePage,
	PipelineQuery,
	ProfileRequest,
	Pull,
	PullChange,
	PullComment,
	PullCommentRequest,
	PullCommits,
	PullPage,
	PullQuery,
	PullRequest,
	PullUpdateRequest,
	Refs,
	Rendered,
	Repo,
	RepoDetail,
	RepoRequest,
	RepoUpdateRequest,
	Restriction,
	RestrictionOrder,
	RestrictionRequest,
	RestrictionUpdateRequest,
	Reviewer,
	ReviewerCondition,
	ReviewerConditionRequest,
	ReviewerConditionUpdateRequest,
	ReviewRequest,
	Role,
	RoleRequest,
	Runner,
	RunnerRequest,
	RunRequest,
	SearchQuery,
	SearchResults,
	SignupRequest,
	SshKey,
	TagPage,
	Task,
	TaskRequest,
	TaskUpdateRequest,
	Team,
	TeamDetail,
	TeamMember,
	TeamRequest,
	TeamUpdateRequest,
	Timeline,
	TimelineItem,
	Token,
	TokenRequest,
	TransferRequest,
	User,
	Webhook,
	WebhookRequest,
	WebhookUpdateRequest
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

const search = (query: Readonly<Record<string, string | number | undefined>>) =>
	new URLSearchParams(
		Object.entries(query).flatMap(([key, value]) =>
			value === undefined ? [] : [[key, String(value)]]
		)
	);

export const issueQuery = (url: URL): IssueQuery => {
	const text = (key: string) => url.searchParams.get(key)?.trim() || undefined;
	const state = text('state');
	return {
		state: state === 'closed' || state === 'all' ? state : 'open',
		label: text('label'),
		assignee: text('assignee'),
		author: text('author'),
		milestone: text('milestone'),
		q: text('q')?.slice(0, ISSUE_SEARCH_LIMIT),
		page: pageOf(url)
	};
};

export const issuesHref = (owner: string, repo: string, query: Partial<IssueQuery> = {}) => {
	const params = search({
		...query,
		state: query.state === 'open' ? undefined : query.state,
		page: query.page === 1 ? undefined : query.page
	});
	return params.size
		? resolve(`/[owner]/[repo]/issues?${params}`, { owner, repo })
		: resolve('/[owner]/[repo]/issues', { owner, repo });
};

export const issueHref = (owner: string, repo: string, number: number) =>
	resolve('/[owner]/[repo]/issues/[number=integer]', { owner, repo, number });

export const pullQuery = (url: URL): PullQuery => {
	const text = (key: string) => url.searchParams.get(key)?.trim() || undefined;
	const state = text('state');
	return {
		state: state === 'merged' || state === 'declined' || state === 'all' ? state : 'open',
		author: text('author'),
		reviewer: text('reviewer'),
		page: pageOf(url)
	};
};

export const pullsHref = (owner: string, repo: string, query: Partial<PullQuery> = {}) => {
	const params = search({
		...query,
		state: query.state === 'open' ? undefined : query.state,
		page: query.page === 1 ? undefined : query.page
	});
	return params.size
		? resolve(`/[owner]/[repo]/pulls?${params}`, { owner, repo })
		: resolve('/[owner]/[repo]/pulls', { owner, repo });
};

const pullTabs = {
	overview: '/[owner]/[repo]/pulls/[number=integer]',
	diff: '/[owner]/[repo]/pulls/[number=integer]/diff',
	commits: '/[owner]/[repo]/pulls/[number=integer]/commits'
} as const;

export const pullHref = (
	owner: string,
	repo: string,
	number: number,
	tab: keyof typeof pullTabs = 'overview'
) => resolve(pullTabs[tab], { owner, repo, number });

export const compareHref = (
	owner: string,
	repo: string,
	branches: { source?: string; target?: string } = {}
) => {
	const params = search(branches);
	return params.size
		? resolve(`/[owner]/[repo]/pulls/new?${params}`, { owner, repo })
		: resolve('/[owner]/[repo]/pulls/new', { owner, repo });
};

export const pipelineQuery = (url: URL): PipelineQuery => ({
	ref: url.searchParams.get('ref')?.trim() || undefined,
	page: pageOf(url)
});

export const pipelinesHref = (owner: string, repo: string, query: Partial<PipelineQuery> = {}) => {
	const params = search({ ...query, page: query.page === 1 ? undefined : query.page });
	return params.size
		? resolve(`/[owner]/[repo]/pipelines?${params}`, { owner, repo })
		: resolve('/[owner]/[repo]/pipelines', { owner, repo });
};

export const pipelineHref = (owner: string, repo: string, id: number, job?: number) =>
	job === undefined
		? resolve('/[owner]/[repo]/pipelines/[id=integer]', { owner, repo, id })
		: resolve('/[owner]/[repo]/pipelines/[id=integer]/jobs/[job=integer]', {
				owner,
				repo,
				id,
				job
			});

export const importQuery = (url: URL): ImportQuery => {
	const status = url.searchParams.get('status');
	return {
		status: IMPORT_ITEM_STATES.find((option) => option === status),
		page: pageOf(url)
	};
};

export const importHref = (id: number, query: Partial<ImportQuery> = {}) => {
	const params = search({ ...query, page: query.page === 1 ? undefined : query.page });
	return params.size
		? resolve(`/admin/imports/[id=integer]?${params}`, { id })
		: resolve('/admin/imports/[id=integer]', { id });
};

export const rerunHref = ({ url, project, repo }: Pick<ImportJob, 'url' | 'project' | 'repo'>) =>
	resolve(`/admin/imports?${search({ url, project, repo: repo ?? undefined })}#new-import`);

export const targetHref = (target: ImportItemTarget) => {
	switch (target.page) {
		case 'org':
			return resolve('/[owner]', { owner: target.org });
		case 'repo':
			return resolve('/[owner]/[repo]', target);
		case 'settings':
			return resolve('/[owner]/[repo]/settings', target);
		case 'pull':
			return pullHref(target.owner, target.repo, target.number);
		default:
			return target satisfies never;
	}
};

export const searchQuery = (url: URL): SearchQuery => {
	const type = url.searchParams.get('type');
	return {
		q: url.searchParams.get('q')?.trim().slice(0, SEARCH_LIMIT) ?? '',
		type: SEARCH_TYPES.find((option) => option.type === type)?.type ?? 'repos',
		repo: url.searchParams.get('repo')?.trim() || undefined,
		page: pageOf(url)
	};
};

export const searchHref = (query: Partial<SearchQuery> = {}) => {
	const params = search({
		q: query.q || undefined,
		type: query.type === 'repos' ? undefined : query.type,
		repo: query.repo,
		page: query.page === 1 ? undefined : query.page
	});
	return params.size ? resolve(`/search?${params}`) : resolve('/search');
};

export const pullChange = (
	shown: Pick<Pull, 'state' | 'head_sha'>,
	latest: Pick<Pull, 'state' | 'head_sha'>
): PullChange | undefined => {
	if (latest.state !== 'open') return latest.state === shown.state ? undefined : latest.state;
	return latest.head_sha === shown.head_sha ? undefined : 'pushed';
};

export const poll = (
	probe: () => Promise<unknown>,
	shown: unknown,
	dependency: `kibotos:${string}`,
	every: number
) => {
	const timer = setInterval(() => {
		probe().then(
			(fresh) => {
				if (JSON.stringify(fresh) !== JSON.stringify(shown)) void invalidate(dependency);
			},
			() => undefined
		);
	}, every);
	return () => clearInterval(timer);
};

const parsed = (text: string): unknown => {
	try {
		return JSON.parse(text);
	} catch {
		return undefined;
	}
};

export const streamedChunk = (data: string): LogChunk | undefined => {
	const body = parsed(data);
	return typeof body === 'object' &&
		body !== null &&
		'seq' in body &&
		Number.isInteger(body.seq) &&
		'text' in body &&
		typeof body.text === 'string'
		? { seq: Number(body.seq), text: body.text }
		: undefined;
};

const isJobStatus = (value: unknown): value is JobStatus =>
	typeof value === 'string' && Object.hasOwn(JOB_STATES, value);

export const streamedStatus = (data: string) => {
	const body = parsed(data);
	const status =
		typeof body === 'object' && body !== null && 'status' in body ? body.status : undefined;
	return isJobStatus(status) ? status : undefined;
};

export const atLeast = (role: Role | null, min: Role) =>
	role !== null && ROLES.indexOf(role) >= ROLES.indexOf(min);

export const tidyMatcher = (matcher: Matcher): Matcher =>
	matcher.kind === 'any' ? matcher : { kind: matcher.kind, value: matcher.value.trim() };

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

export const notFound = (caught: unknown) => {
	if (caught instanceof ApiError && caught.status === 404) return undefined;
	throw caught;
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

const issuePath = (owner: string, name: string, number: number) =>
	`${repoPath(owner, name)}/issues/${number}`;

const pullPath = (owner: string, name: string, number: number) =>
	`${repoPath(owner, name)}/pulls/${number}`;

const hookPath = (owner: string, name: string, id: number) =>
	`${repoPath(owner, name)}/hooks/${id}`;

const orgPath = (org: string) => `/orgs/${encodeURIComponent(org)}`;

const teamPath = (org: string, team: string) => `${orgPath(org)}/teams/${encodeURIComponent(team)}`;

const pipelinePath = (owner: string, name: string, id: number) =>
	`${repoPath(owner, name)}/pipelines/${id}`;

export const logStreamHref = (owner: string, name: string, job: number, after: number) =>
	`/api/v1${repoPath(owner, name)}/jobs/${job}/log/stream?after=${after}`;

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
	repos: (page: number, owner?: string) =>
		call('GET', `/repos?${search({ owner, page })}`).then(read<Repo[]>),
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
	deleteBranch: (owner: string, name: string, branch: string) =>
		send('DELETE', `${repoPath(owner, name)}/branches/${encodeURIComponent(branch)}`).then(done),
	tags: (owner: string, name: string, page: number) =>
		call('GET', `${repoPath(owner, name)}/tags?page=${page}`).then(read<TagPage>),
	issues: (owner: string, name: string, query: IssueQuery) =>
		call('GET', `${repoPath(owner, name)}/issues?${search(query)}`).then(read<IssuePage>),
	issue: (owner: string, name: string, number: number) =>
		call('GET', issuePath(owner, name, number)).then(read<Issue>),
	createIssue: (owner: string, name: string, body: IssueRequest) =>
		send('POST', `${repoPath(owner, name)}/issues`, body).then(read<Issue>),
	updateIssue: (owner: string, name: string, number: number, body: IssueUpdateRequest) =>
		send('PATCH', issuePath(owner, name, number), body).then(read<Issue>),
	timeline: (owner: string, name: string, number: number, page: number) =>
		call('GET', `${issuePath(owner, name, number)}/timeline?page=${page}`).then(read<Timeline>),
	comment: (owner: string, name: string, number: number, body: CommentRequest) =>
		send('POST', `${issuePath(owner, name, number)}/comments`, body).then(read<TimelineItem>),
	editComment: (owner: string, name: string, number: number, id: number, body: CommentRequest) =>
		send('PATCH', `${issuePath(owner, name, number)}/comments/${id}`, body).then(
			read<TimelineItem>
		),
	deleteComment: (owner: string, name: string, number: number, id: number) =>
		send('DELETE', `${issuePath(owner, name, number)}/comments/${id}`).then(done),
	labels: (owner: string, name: string) =>
		call('GET', `${repoPath(owner, name)}/labels`).then(read<Label[]>),
	createLabel: (owner: string, name: string, body: LabelRequest) =>
		send('POST', `${repoPath(owner, name)}/labels`, body).then(read<Label>),
	updateLabel: (owner: string, name: string, id: number, body: LabelUpdateRequest) =>
		send('PATCH', `${repoPath(owner, name)}/labels/${id}`, body).then(read<Label>),
	deleteLabel: (owner: string, name: string, id: number) =>
		send('DELETE', `${repoPath(owner, name)}/labels/${id}`).then(done),
	milestones: (owner: string, name: string, state: MilestoneState | 'all') =>
		call('GET', `${repoPath(owner, name)}/milestones?state=${state}`).then(read<Milestone[]>),
	createMilestone: (owner: string, name: string, body: MilestoneRequest) =>
		send('POST', `${repoPath(owner, name)}/milestones`, body).then(read<Milestone>),
	updateMilestone: (owner: string, name: string, id: number, body: MilestoneUpdateRequest) =>
		send('PATCH', `${repoPath(owner, name)}/milestones/${id}`, body).then(read<Milestone>),
	deleteMilestone: (owner: string, name: string, id: number) =>
		send('DELETE', `${repoPath(owner, name)}/milestones/${id}`).then(done),
	compare: (owner: string, name: string, source: string, target: string) =>
		call('GET', `${repoPath(owner, name)}/compare?${search({ source, target })}`).then(
			read<Compare>
		),
	pulls: (owner: string, name: string, query: PullQuery) =>
		call('GET', `${repoPath(owner, name)}/pulls?${search(query)}`).then(read<PullPage>),
	pull: (owner: string, name: string, number: number) =>
		call('GET', pullPath(owner, name, number)).then(read<Pull>),
	createPull: (owner: string, name: string, body: PullRequest) =>
		send('POST', `${repoPath(owner, name)}/pulls`, body).then(read<Pull>),
	updatePull: (owner: string, name: string, number: number, body: PullUpdateRequest) =>
		send('PATCH', pullPath(owner, name, number), body).then(read<Pull>),
	pullDiff: (owner: string, name: string, number: number) =>
		call('GET', `${pullPath(owner, name, number)}/diff`).then(read<Diff>),
	pullCommits: (owner: string, name: string, number: number, page: number) =>
		call('GET', `${pullPath(owner, name, number)}/commits?page=${page}`).then(read<PullCommits>),
	activity: (owner: string, name: string, number: number) =>
		call('GET', `${pullPath(owner, name, number)}/activity`).then(read<Activity>),
	pullComment: (owner: string, name: string, number: number, body: PullCommentRequest) =>
		send('POST', `${pullPath(owner, name, number)}/comments`, body).then(read<PullComment>),
	editPullComment: (
		owner: string,
		name: string,
		number: number,
		id: number,
		body: CommentRequest
	) =>
		send('PATCH', `${pullPath(owner, name, number)}/comments/${id}`, body).then(read<PullComment>),
	deletePullComment: (owner: string, name: string, number: number, id: number) =>
		send('DELETE', `${pullPath(owner, name, number)}/comments/${id}`).then(done),
	addTask: (owner: string, name: string, number: number, comment: number, body: TaskRequest) =>
		send('POST', `${pullPath(owner, name, number)}/comments/${comment}/tasks`, body).then(
			read<Task>
		),
	updateTask: (owner: string, name: string, number: number, id: number, body: TaskUpdateRequest) =>
		send('PATCH', `${pullPath(owner, name, number)}/tasks/${id}`, body).then(read<Task>),
	deleteTask: (owner: string, name: string, number: number, id: number) =>
		send('DELETE', `${pullPath(owner, name, number)}/tasks/${id}`).then(done),
	review: (owner: string, name: string, number: number, body: ReviewRequest) =>
		send('PUT', `${pullPath(owner, name, number)}/review`, body).then(read<Reviewer>),
	merge: (owner: string, name: string, number: number, body: MergeRequest) =>
		send('POST', `${pullPath(owner, name, number)}/merge`, body).then(read<MergedPull>),
	decline: (owner: string, name: string, number: number) =>
		send('POST', `${pullPath(owner, name, number)}/decline`).then(read<Pull>),
	reopen: (owner: string, name: string, number: number) =>
		send('POST', `${pullPath(owner, name, number)}/reopen`).then(read<Pull>),
	markdown: (owner: string, name: string, body: MarkdownRequest) =>
		send('POST', `${repoPath(owner, name)}/markdown`, body).then(read<Rendered>),
	members: (owner: string, name: string) =>
		call('GET', `${repoPath(owner, name)}/members`).then(read<Member[]>),
	collaborators: (owner: string, name: string) =>
		call('GET', `${repoPath(owner, name)}/collaborators`).then(read<Member[]>),
	setCollaborator: (owner: string, name: string, username: string, body: CollaboratorRequest) =>
		send(
			'PUT',
			`${repoPath(owner, name)}/collaborators/${encodeURIComponent(username)}`,
			body
		).then(read<Member>),
	removeCollaborator: (owner: string, name: string, username: string) =>
		send('DELETE', `${repoPath(owner, name)}/collaborators/${encodeURIComponent(username)}`).then(
			done
		),
	restrictions: (owner: string, name: string) =>
		call('GET', `${repoPath(owner, name)}/branch-permissions`).then(read<Restriction[]>),
	createRestriction: (owner: string, name: string, body: RestrictionRequest) =>
		send('POST', `${repoPath(owner, name)}/branch-permissions`, body).then(read<Restriction>),
	updateRestriction: (owner: string, name: string, id: number, body: RestrictionUpdateRequest) =>
		send('PATCH', `${repoPath(owner, name)}/branch-permissions/${id}`, body).then(
			read<Restriction>
		),
	deleteRestriction: (owner: string, name: string, id: number) =>
		send('DELETE', `${repoPath(owner, name)}/branch-permissions/${id}`).then(done),
	orderRestrictions: (owner: string, name: string, body: RestrictionOrder) =>
		send('PUT', `${repoPath(owner, name)}/branch-permissions/order`, body).then(
			read<Restriction[]>
		),
	previewMatcher: (owner: string, name: string, matcher: Matcher) =>
		call('GET', `${repoPath(owner, name)}/branch-permissions/preview?${search(matcher)}`).then(
			read<MatcherPreview>
		),
	reviewerConditions: (owner: string, name: string) =>
		call('GET', `${repoPath(owner, name)}/default-reviewers`).then(read<ReviewerCondition[]>),
	createReviewerCondition: (owner: string, name: string, body: ReviewerConditionRequest) =>
		send('POST', `${repoPath(owner, name)}/default-reviewers`, body).then(read<ReviewerCondition>),
	updateReviewerCondition: (
		owner: string,
		name: string,
		id: number,
		body: ReviewerConditionUpdateRequest
	) =>
		send('PATCH', `${repoPath(owner, name)}/default-reviewers/${id}`, body).then(
			read<ReviewerCondition>
		),
	deleteReviewerCondition: (owner: string, name: string, id: number) =>
		send('DELETE', `${repoPath(owner, name)}/default-reviewers/${id}`).then(done),
	pipelines: (owner: string, name: string, query: PipelineQuery) =>
		call('GET', `${repoPath(owner, name)}/pipelines?${search(query)}`).then(read<PipelinePage>),
	pipeline: (owner: string, name: string, id: number) =>
		call('GET', pipelinePath(owner, name, id)).then(read<Pipeline>),
	runPipeline: (owner: string, name: string, body: RunRequest) =>
		send('POST', `${repoPath(owner, name)}/pipelines`, body).then(read<Pipeline>),
	cancelPipeline: (owner: string, name: string, id: number) =>
		send('POST', `${pipelinePath(owner, name, id)}/cancel`).then(read<Pipeline>),
	retryPipeline: (owner: string, name: string, id: number) =>
		send('POST', `${pipelinePath(owner, name, id)}/retry`).then(read<Pipeline>),
	jobLog: (owner: string, name: string, job: number, after: number) =>
		call(
			'GET',
			`${repoPath(owner, name)}/jobs/${job}/log?${search({ after, limit: LOG_PAGE })}`
		).then(read<LogPage>),
	runners: (from: Origin) => get<Runner[]>('/admin/runners', from),
	createRunner: (body: RunnerRequest) =>
		send('POST', '/admin/runners', body).then(read<CreatedRunner>),
	deleteRunner: (id: number) => send('DELETE', `/admin/runners/${id}`).then(done),
	imports: (page: number, from: Origin) =>
		get<ImportPage>(`/admin/imports?${search({ page })}`, from),
	createImport: (body: ImportRequest) => send('POST', '/admin/imports', body).then(read<ImportJob>),
	importJob: (id: number, query: ImportQuery, from: Origin) =>
		get<ImportDetail>(`/admin/imports/${id}?${search(query)}`, from),
	cancelImport: (id: number) => send('POST', `/admin/imports/${id}/cancel`).then(read<ImportJob>),
	owner: (name: string) => call('GET', `/owners/${encodeURIComponent(name)}`).then(read<Owner>),
	myOrgs: () => call('GET', '/user/orgs').then(read<Membership[]>),
	createOrg: (body: OrgRequest) => send('POST', '/orgs', body).then(read<Org>),
	updateOrg: (org: string, body: OrgUpdateRequest) =>
		send('PATCH', orgPath(org), body).then(read<Org>),
	orgMembers: (org: string) => call('GET', `${orgPath(org)}/members`).then(read<Member[]>),
	setOrgMember: (org: string, username: string, body: RoleRequest) =>
		send('PUT', `${orgPath(org)}/members/${encodeURIComponent(username)}`, body).then(read<Member>),
	removeOrgMember: (org: string, username: string) =>
		send('DELETE', `${orgPath(org)}/members/${encodeURIComponent(username)}`).then(done),
	teams: (org: string) => call('GET', `${orgPath(org)}/teams`).then(read<Team[]>),
	createTeam: (org: string, body: TeamRequest) =>
		send('POST', `${orgPath(org)}/teams`, body).then(read<Team>),
	team: (org: string, team: string) => call('GET', teamPath(org, team)).then(read<TeamDetail>),
	updateTeam: (org: string, team: string, body: TeamUpdateRequest) =>
		send('PATCH', teamPath(org, team), body).then(read<TeamDetail>),
	deleteTeam: (org: string, team: string) => send('DELETE', teamPath(org, team)).then(done),
	addTeamMember: (org: string, team: string, username: string) =>
		send('PUT', `${teamPath(org, team)}/members/${encodeURIComponent(username)}`).then(
			read<TeamMember>
		),
	removeTeamMember: (org: string, team: string, username: string) =>
		send('DELETE', `${teamPath(org, team)}/members/${encodeURIComponent(username)}`).then(done),
	grantTeam: (org: string, team: string, repo: string, body: GrantRequest) =>
		send('PUT', `${teamPath(org, team)}/repos/${encodeURIComponent(repo)}`, body).then(done),
	revokeTeam: (org: string, team: string, repo: string) =>
		send('DELETE', `${teamPath(org, team)}/repos/${encodeURIComponent(repo)}`).then(done),
	transferRepo: (owner: string, name: string, body: TransferRequest) =>
		send('POST', `${repoPath(owner, name)}/transfer`, body).then(read<RepoDetail>),
	hooks: (owner: string, name: string) =>
		call('GET', `${repoPath(owner, name)}/hooks`).then(read<Webhook[]>),
	createHook: (owner: string, name: string, body: WebhookRequest) =>
		send('POST', `${repoPath(owner, name)}/hooks`, body).then(read<CreatedWebhook>),
	updateHook: (owner: string, name: string, id: number, body: WebhookUpdateRequest) =>
		send('PATCH', hookPath(owner, name, id), body).then(read<Webhook>),
	deleteHook: (owner: string, name: string, id: number) =>
		send('DELETE', hookPath(owner, name, id)).then(done),
	testHook: (owner: string, name: string, id: number) =>
		send('POST', `${hookPath(owner, name, id)}/test`).then(read<DeliverySummary>),
	deliveries: (owner: string, name: string, id: number, page: number) =>
		call('GET', `${hookPath(owner, name, id)}/deliveries?page=${page}`).then(read<DeliveryPage>),
	delivery: (owner: string, name: string, id: number, delivery: number) =>
		call('GET', `${hookPath(owner, name, id)}/deliveries/${delivery}`).then(read<Delivery>),
	redeliver: (owner: string, name: string, id: number, delivery: number) =>
		send('POST', `${hookPath(owner, name, id)}/deliveries/${delivery}/redeliver`).then(
			read<DeliverySummary>
		),
	deployKeys: (owner: string, name: string) =>
		call('GET', `${repoPath(owner, name)}/keys`).then(read<DeployKey[]>),
	addDeployKey: (owner: string, name: string, body: DeployKeyRequest) =>
		send('POST', `${repoPath(owner, name)}/keys`, body).then(read<DeployKey>),
	removeDeployKey: (owner: string, name: string, id: number) =>
		send('DELETE', `${repoPath(owner, name)}/keys/${id}`).then(done),
	search: ({ q, type, repo, page }: SearchQuery) =>
		call('GET', `/search?${search({ q, type, repo, page })}`).then(read<SearchResults>),
	openapi: () => call('GET', '/openapi.json').then(read<OpenApiDocument>)
};

export const pullNoteActions = (
	owner: string,
	name: string,
	{ number, state }: Pick<Pull, 'number' | 'state'>
): NoteActions => {
	const then = async (change: Promise<unknown>) => {
		await change;
		await refreshAll();
	};
	const comments = {
		edit: (id, body) => then(api.editPullComment(owner, name, number, id, { body })),
		remove: (id) => then(api.deletePullComment(owner, name, number, id)),
		reply: (parent, body) => then(api.pullComment(owner, name, number, { body, parent }))
	} satisfies NoteActions;
	if (state !== 'open') return comments;
	return {
		...comments,
		addTask: (comment, body) => then(api.addTask(owner, name, number, comment, { body })),
		setTask: (task, change) => then(api.updateTask(owner, name, number, task, change)),
		removeTask: (task) => then(api.deleteTask(owner, name, number, task))
	};
};
