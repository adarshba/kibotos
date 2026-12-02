import { isRedirect } from '@sveltejs/kit';
import { afterEach, beforeEach, describe, expect, mock, test } from 'bun:test';

const navigations: string[] = [];

await mock.module('$app/navigation', () => ({
	goto: (url: string) => {
		navigations.push(url);
		return Promise.resolve();
	},
	refreshAll: () => Promise.resolve()
}));
await mock.module('$app/paths', () => ({
	resolve: (id: string, params: Record<string, string | number> = {}) =>
		id.replace(/\/\[(?:\.\.\.)?(\w+)(?:=\w+)?\]/g, (_, name: string) =>
			params[name] ? `/${params[name]}` : ''
		)
}));

const {
	api,
	ApiError,
	branchRev,
	commitHref,
	commitsHref,
	compareHref,
	issueHref,
	issueQuery,
	issuesHref,
	notFound,
	pipelineHref,
	pipelineQuery,
	pipelinesHref,
	pullHref,
	pullQuery,
	pullsHref,
	rawHref,
	refChoices,
	safeNext,
	streamedChunk,
	streamedStatus,
	tidyMatcher,
	treeHref
} = await import('./api.ts');

const requests: Request[] = [];
let reply: () => Response | Promise<Response>;
const realFetch = globalThis.fetch;
const here = new URL('http://kibotos.test/settings/tokens');

beforeEach(() => {
	requests.length = 0;
	navigations.length = 0;
	globalThis.fetch = Object.assign(
		async (input: RequestInfo | URL, init?: RequestInit) => {
			requests.push(
				new Request(
					new URL(input instanceof Request ? input.url : input, 'http://kibotos.test'),
					init
				)
			);
			return reply();
		},
		{ preconnect: realFetch.preconnect }
	);
	Object.assign(globalThis, { location: { pathname: '/settings/tokens', search: '?tab=1' } });
});

afterEach(() => {
	globalThis.fetch = realFetch;
});

const failWith = (status: number, error: object, headers: HeadersInit = {}) =>
	(reply = () => Response.json({ error }, { status, headers }));

const caught = async (promise: Promise<unknown>) => {
	try {
		await promise;
	} catch (error) {
		if (error instanceof ApiError) return error;
		throw error;
	}
	throw new Error('expected the call to fail');
};

describe('safeNext', () => {
	test('keeps paths on this site', () => {
		expect(safeNext('/mira/dotfiles/settings?tab=1')).toBe('/mira/dotfiles/settings?tab=1');
	});

	test('falls back to the dashboard for anything that could leave the site', () => {
		for (const next of [null, '', 'https://evil.test', '//evil.test', '/\\evil.test', 'mira']) {
			expect(safeNext(next)).toBe('/');
		}
	});
});

describe('requests', () => {
	test('reads send no CSRF header and mutations send it with a JSON body', async () => {
		reply = () => Response.json([]);
		await api.tokens(here);
		reply = () => new Response(null, { status: 204 });
		await api.revokeToken(7);
		reply = () => Response.json({ id: 1 }, { status: 201 });
		await api.createRepo({ name: 'dotfiles', visibility: 'public' });

		const [read, revoke, create] = requests;
		expect(read?.method).toBe('GET');
		expect(read?.headers.has('x-kibotos-csrf')).toBe(false);
		expect(revoke?.method).toBe('DELETE');
		expect(new URL(revoke?.url ?? '').pathname).toBe('/api/v1/user/tokens/7');
		expect(revoke?.headers.get('x-kibotos-csrf')).toBe('1');
		expect(create?.headers.get('content-type')).toBe('application/json');
		expect(await create?.json()).toEqual({ name: 'dotfiles', visibility: 'public' });
	});

	test('encodes owner and repo names into the path', async () => {
		reply = () => Response.json({});
		await api.repo('mira', 'a b');
		expect(new URL(requests[0]?.url ?? '').pathname).toBe('/api/v1/repos/mira/a%20b');
	});
});

describe('browsing', () => {
	test('a ref with a slash stays one segment and each path segment is escaped', () => {
		expect(treeHref('mira', 'dotfiles', 'feature/x', 'docs/a b/#1.md')).toBe(
			'/mira/dotfiles/tree/feature%2Fx/docs/a%20b/%231.md'
		);
		expect(treeHref('mira', 'dotfiles', 'main')).toBe('/mira/dotfiles/tree/main');
	});

	test('contents asks for the default branch unless a ref is given', async () => {
		reply = () => Response.json({ kind: 'tree', entries: [] });
		await api.contents('mira', 'dotfiles');
		await api.contents('mira', 'dotfiles', 'feature/x', 'src/a b.rs');
		const [root, file] = requests.map((request) => new URL(request.url));
		expect(root?.pathname).toBe('/api/v1/repos/mira/dotfiles/contents');
		expect(root?.searchParams.has('ref')).toBe(false);
		expect(file?.searchParams.get('ref')).toBe('feature/x');
		expect(file?.searchParams.get('path')).toBe('src/a b.rs');
	});

	test('a tag that shares a branch name links by its full name and is picked as the tag', () => {
		const refs = {
			default_branch: 'main',
			branches: [
				{ name: 'main', commit: 'a' },
				{ name: 'v1', commit: 'b' }
			],
			tags: [
				{ name: 'v1', commit: 'c' },
				{ name: 'v2', commit: 'd' }
			]
		};
		const bare = refChoices(refs, 'v1');
		expect(bare.tags.map(({ rev }) => rev)).toEqual(['refs/tags/v1', 'v2']);
		expect(bare.branches.map(({ rev }) => rev)).toEqual(['main', 'v1']);
		expect(bare.selected).toMatchObject({ kind: 'Branch', name: 'v1' });
		expect(refChoices(refs, 'refs/tags/v1').selected).toMatchObject({ kind: 'Tag', name: 'v1' });
		expect(refChoices(refs, 'refs/heads/v1').selected).toMatchObject({
			kind: 'Branch',
			name: 'v1'
		});
		expect(refChoices(refs, 'v2').selected).toMatchObject({ kind: 'Tag', name: 'v2' });
		expect(refChoices(refs, 'abc123').selected).toBeUndefined();
	});

	test('raw links pin the commit that was shown', () => {
		const raw = new URL(rawHref('mira', 'dotfiles', 'abc123', 'img/logo&1.png'), 'http://k.test');
		expect(raw.pathname).toBe('/api/v1/repos/mira/dotfiles/raw');
		expect(raw.searchParams.get('ref')).toBe('abc123');
		expect(raw.searchParams.get('path')).toBe('img/logo&1.png');
	});
});

describe('history', () => {
	test('history links keep a slashed ref in one segment and escape each path segment', () => {
		expect(commitsHref('mira', 'dotfiles', 'feature/x', 'docs/a b/#1.md')).toBe(
			'/mira/dotfiles/commits/feature%2Fx/docs/a%20b/%231.md'
		);
		expect(commitsHref('mira', 'dotfiles', 'main')).toBe('/mira/dotfiles/commits/main');
		expect(commitHref('mira', 'dotfiles', 'abc1234')).toBe('/mira/dotfiles/commit/abc1234');
	});

	test('the log asks for the ref and page, and a path only when one is given', async () => {
		reply = () => Response.json({ commits: [], more: false });
		await api.commits('mira', 'dotfiles', 'feature/x', '', 1);
		await api.commits('mira', 'dotfiles', 'main', 'src/a b.rs', 3);
		const [whole, file] = requests.map((request) => new URL(request.url));
		expect(whole?.pathname).toBe('/api/v1/repos/mira/dotfiles/commits');
		expect(whole?.searchParams.get('ref')).toBe('feature/x');
		expect(whole?.searchParams.has('path')).toBe(false);
		expect(whole?.searchParams.get('page')).toBe('1');
		expect(file?.searchParams.get('path')).toBe('src/a b.rs');
		expect(file?.searchParams.get('page')).toBe('3');
	});

	test('a commit, branches and tags are read from their own paths', async () => {
		reply = () => Response.json({});
		await api.commit('mira', 'dotfiles', 'abc1234');
		await api.branches('mira', 'dotfiles', 2);
		await api.tags('mira', 'dotfiles', 1);
		expect(
			requests.map(({ url }) => new URL(url)).map(({ pathname, search }) => pathname + search)
		).toEqual([
			'/api/v1/repos/mira/dotfiles/commits/abc1234',
			'/api/v1/repos/mira/dotfiles/branches?page=2',
			'/api/v1/repos/mira/dotfiles/tags?page=1'
		]);
	});

	test('a branch whose name looks like a full ref links by its full name', () => {
		expect(branchRev('main')).toBe('main');
		expect(branchRev('refs/tags/v1')).toBe('refs/heads/refs/tags/v1');
	});
});

describe('issues', () => {
	const at = (search: string) => new URL(`http://kibotos.test/mira/dotfiles/issues${search}`);

	test('the list query defaults to open issues on page one', () => {
		expect(issueQuery(at(''))).toEqual({
			state: 'open',
			label: undefined,
			assignee: undefined,
			author: undefined,
			milestone: undefined,
			q: undefined,
			page: 1
		});
	});

	test('the list query keeps filters, drops blanks and refuses states the server rejects', () => {
		const query = issueQuery(
			at(`?state=closed&label=bug&assignee=%20&author=bob&milestone=v1&q=${'x'.repeat(250)}&page=3`)
		);
		expect(query).toMatchObject({ state: 'closed', label: 'bug', author: 'bob', milestone: 'v1' });
		expect(query.assignee).toBeUndefined();
		expect(query.q).toHaveLength(200);
		expect(query.page).toBe(3);
		expect(issueQuery(at('?state=merged')).state).toBe('open');
	});

	test('list links keep filters and leave defaults out of the URL', () => {
		expect(issuesHref('mira', 'dotfiles')).toBe('/mira/dotfiles/issues');
		expect(issuesHref('mira', 'dotfiles', { state: 'open', page: 1 })).toBe(
			'/mira/dotfiles/issues'
		);
		const link = new URL(
			issuesHref('mira', 'dotfiles', { state: 'all', label: 'good first issue', page: 2 }),
			'http://kibotos.test'
		);
		expect(link.pathname).toBe('/mira/dotfiles/issues');
		expect([...link.searchParams]).toEqual([
			['state', 'all'],
			['label', 'good first issue'],
			['page', '2']
		]);
		expect(issueHref('mira', 'dotfiles', 12)).toBe('/mira/dotfiles/issues/12');
	});

	test('the list request sends only the filters that are set', async () => {
		reply = () => Response.json({ issues: [], more: false, open: 0, closed: 0 });
		await api.issues('mira', 'dotfiles', issueQuery(at('?label=bug&q=crash')));
		const url = new URL(requests[0]?.url ?? '');
		expect(url.pathname).toBe('/api/v1/repos/mira/dotfiles/issues');
		expect([...url.searchParams]).toEqual([
			['state', 'open'],
			['label', 'bug'],
			['q', 'crash'],
			['page', '1']
		]);
	});

	test('issue, comment, label, milestone and collaborator calls use their own paths', async () => {
		reply = () => Response.json({});
		await api.issue('mira', 'dotfiles', 4);
		await api.updateIssue('mira', 'dotfiles', 4, { state: 'closed' });
		await api.timeline('mira', 'dotfiles', 4, 2);
		await api.comment('mira', 'dotfiles', 4, { body: 'hi' });
		await api.editComment('mira', 'dotfiles', 4, 9, { body: 'hi!' });
		await api.markdown('mira', 'dotfiles', { text: '#4' });
		await api.milestones('mira', 'dotfiles', 'all');
		await api.setCollaborator('mira', 'dotfiles', 'bob', { role: 'developer' });
		await api.profile('bob');
		await api.repos(2, 'bob');
		expect(
			requests.map(({ method, url }) => `${method} ${new URL(url).pathname}${new URL(url).search}`)
		).toEqual([
			'GET /api/v1/repos/mira/dotfiles/issues/4',
			'PATCH /api/v1/repos/mira/dotfiles/issues/4',
			'GET /api/v1/repos/mira/dotfiles/issues/4/timeline?page=2',
			'POST /api/v1/repos/mira/dotfiles/issues/4/comments',
			'PATCH /api/v1/repos/mira/dotfiles/issues/4/comments/9',
			'POST /api/v1/repos/mira/dotfiles/markdown',
			'GET /api/v1/repos/mira/dotfiles/milestones?state=all',
			'PUT /api/v1/repos/mira/dotfiles/collaborators/bob',
			'GET /api/v1/users/bob',
			'GET /api/v1/repos?owner=bob&page=2'
		]);
		expect(await requests[1]?.json()).toEqual({ state: 'closed' });
	});

	test('a taken label name is reported on the name field', async () => {
		failWith(409, { code: 'label_taken', message: 'exists' });
		const error = await caught(
			api.createLabel('mira', 'dotfiles', { name: 'bug', color: '#b5452f' })
		);
		expect(error.field).toBe('name');
		expect(error.message).toContain('already has a label');
	});
});

describe('pull requests', () => {
	const at = (search: string) => new URL(`http://kibotos.test/mira/dotfiles/pulls${search}`);

	test('the list query defaults to open pull requests and refuses unknown states', () => {
		expect(pullQuery(at(''))).toEqual({
			state: 'open',
			author: undefined,
			reviewer: undefined,
			page: 1
		});
		expect(pullQuery(at('?state=declined&reviewer=bob&author=%20&page=2'))).toEqual({
			state: 'declined',
			author: undefined,
			reviewer: 'bob',
			page: 2
		});
		expect(pullQuery(at('?state=closed')).state).toBe('open');
	});

	test('links leave defaults out and keep each tab and branch pair', () => {
		expect(pullsHref('mira', 'dotfiles', { state: 'open', page: 1 })).toBe('/mira/dotfiles/pulls');
		expect(pullsHref('mira', 'dotfiles', { state: 'merged', author: 'bob', page: 1 })).toBe(
			'/mira/dotfiles/pulls?state=merged&author=bob'
		);
		expect(pullHref('mira', 'dotfiles', 7)).toBe('/mira/dotfiles/pulls/7');
		expect(pullHref('mira', 'dotfiles', 7, 'diff')).toBe('/mira/dotfiles/pulls/7/diff');
		expect(pullHref('mira', 'dotfiles', 7, 'commits')).toBe('/mira/dotfiles/pulls/7/commits');
		expect(compareHref('mira', 'dotfiles')).toBe('/mira/dotfiles/pulls/new');
		expect(compareHref('mira', 'dotfiles', { source: 'feature/x', target: 'main' })).toBe(
			'/mira/dotfiles/pulls/new?source=feature%2Fx&target=main'
		);
	});

	test('each pull request call uses its own method and path', async () => {
		reply = () => Response.json({});
		await api.compare('mira', 'dotfiles', 'feature/x', 'main');
		await api.pulls('mira', 'dotfiles', pullQuery(at('?reviewer=bob')));
		await api.createPull('mira', 'dotfiles', { title: 'T', source: 'f', target: 'main' });
		await api.pull('mira', 'dotfiles', 7);
		await api.updatePull('mira', 'dotfiles', 7, { reviewers: ['bob'] });
		await api.pullDiff('mira', 'dotfiles', 7);
		await api.pullCommits('mira', 'dotfiles', 7, 2);
		await api.activity('mira', 'dotfiles', 7);
		await api.pullComment('mira', 'dotfiles', 7, {
			body: 'here',
			anchor: { path: 'a.rs', side: 'new', line: 3 }
		});
		await api.editPullComment('mira', 'dotfiles', 7, 9, { body: 'there' });
		await api.addTask('mira', 'dotfiles', 7, 9, { body: 'fix it' });
		await api.updateTask('mira', 'dotfiles', 7, 4, { state: 'resolved' });
		await api.review('mira', 'dotfiles', 7, { state: 'approved' });
		await api.merge('mira', 'dotfiles', 7, { strategy: 'squash', head: 'abc' });
		await api.decline('mira', 'dotfiles', 7);
		await api.reopen('mira', 'dotfiles', 7);
		reply = () => new Response(null, { status: 204 });
		await api.deletePullComment('mira', 'dotfiles', 7, 9);
		await api.deleteTask('mira', 'dotfiles', 7, 4);
		expect(
			requests.map(({ method, url }) => `${method} ${new URL(url).pathname}${new URL(url).search}`)
		).toEqual([
			'GET /api/v1/repos/mira/dotfiles/compare?source=feature%2Fx&target=main',
			'GET /api/v1/repos/mira/dotfiles/pulls?state=open&reviewer=bob&page=1',
			'POST /api/v1/repos/mira/dotfiles/pulls',
			'GET /api/v1/repos/mira/dotfiles/pulls/7',
			'PATCH /api/v1/repos/mira/dotfiles/pulls/7',
			'GET /api/v1/repos/mira/dotfiles/pulls/7/diff',
			'GET /api/v1/repos/mira/dotfiles/pulls/7/commits?page=2',
			'GET /api/v1/repos/mira/dotfiles/pulls/7/activity',
			'POST /api/v1/repos/mira/dotfiles/pulls/7/comments',
			'PATCH /api/v1/repos/mira/dotfiles/pulls/7/comments/9',
			'POST /api/v1/repos/mira/dotfiles/pulls/7/comments/9/tasks',
			'PATCH /api/v1/repos/mira/dotfiles/pulls/7/tasks/4',
			'PUT /api/v1/repos/mira/dotfiles/pulls/7/review',
			'POST /api/v1/repos/mira/dotfiles/pulls/7/merge',
			'POST /api/v1/repos/mira/dotfiles/pulls/7/decline',
			'POST /api/v1/repos/mira/dotfiles/pulls/7/reopen',
			'DELETE /api/v1/repos/mira/dotfiles/pulls/7/comments/9',
			'DELETE /api/v1/repos/mira/dotfiles/pulls/7/tasks/4'
		]);
		expect(await requests[8]?.json()).toEqual({
			body: 'here',
			anchor: { path: 'a.rs', side: 'new', line: 3 }
		});
	});

	test('a merge that lost a race says what moved', async () => {
		for (const [code, words] of [
			['head_moved', 'New commits arrived'],
			['target_moved', 'target branch moved'],
			['not_fast_forward', 'Merge or squash instead'],
			['checks_failed', 'merge check no longer passes']
		] as const) {
			failWith(409, { code, message: code });
			const error = await caught(
				api.merge('mira', 'dotfiles', 7, { strategy: 'merge', head: 'a' })
			);
			expect(error.code).toBe(code);
			expect(error.message).toContain(words);
		}
	});

	test('a missing number resolves to nothing while other failures still throw', async () => {
		failWith(404, { code: 'not_found', message: 'gone' });
		expect(await api.pull('mira', 'dotfiles', 3).catch(notFound)).toBeUndefined();
		failWith(403, { code: 'forbidden', message: 'no' });
		expect((await caught(api.pull('mira', 'dotfiles', 3).catch(notFound))).status).toBe(403);
	});
});

describe('branch permissions', () => {
	test('the preview asks by matcher kind and sends a value only for names and patterns', async () => {
		reply = () => Response.json({ branches: [], tags: [], more: false });
		await api.previewMatcher('mira', 'dotfiles', { kind: 'any' });
		await api.previewMatcher('mira', 'dotfiles', { kind: 'pattern', value: 'release/**' });
		const [any, pattern] = requests.map((request) => new URL(request.url));
		expect(any?.pathname).toBe('/api/v1/repos/mira/dotfiles/branch-permissions/preview');
		expect([...(any?.searchParams ?? [])]).toEqual([['kind', 'any']]);
		expect(pattern?.searchParams.get('kind')).toBe('pattern');
		expect(pattern?.searchParams.get('value')).toBe('release/**');
	});

	test('reordering puts the full id list with the CSRF header', async () => {
		reply = () => Response.json([]);
		await api.orderRestrictions('mira', 'dotfiles', { ids: [3, 1, 2] });
		const [order] = requests;
		expect(order?.method).toBe('PUT');
		expect(new URL(order?.url ?? '').pathname).toBe(
			'/api/v1/repos/mira/dotfiles/branch-permissions/order'
		);
		expect(order?.headers.get('x-kibotos-csrf')).toBe('1');
		expect(await order?.json()).toEqual({ ids: [3, 1, 2] });
	});

	test('an existing restriction gets a readable conflict message', async () => {
		failWith(409, { code: 'restriction_exists', message: 'duplicate' });
		const error = await caught(
			api.createRestriction('mira', 'dotfiles', {
				matcher: { kind: 'branch', value: 'main' },
				kind: 'read_only'
			})
		);
		expect(error.code).toBe('restriction_exists');
		expect(error.message).toBe('That branch already has this restriction.');
	});

	test('matcher values are sent without surrounding spaces', () => {
		expect(tidyMatcher({ kind: 'branch', value: '  main ' })).toEqual({
			kind: 'branch',
			value: 'main'
		});
		expect(tidyMatcher({ kind: 'any' })).toEqual({ kind: 'any' });
	});
});

describe('errors', () => {
	test('a known conflict gets a readable message on the field it concerns', async () => {
		failWith(409, { code: 'key_taken', message: 'fingerprint exists' });
		const error = await caught(api.addKey({ key: 'ssh-ed25519 AAAA' }));
		expect(error.status).toBe(409);
		expect(error.code).toBe('key_taken');
		expect(error.field).toBe('key');
		expect(error.message).toContain('already in use');
	});

	test('validation errors keep the server message and field', async () => {
		failWith(422, { code: 'invalid', message: "name 'new' is reserved", field: 'name' });
		const error = await caught(api.createRepo({ name: 'new' }));
		expect(error.message).toBe("name 'new' is reserved");
		expect(error.field).toBe('name');
	});

	test('rate limiting says how long to wait', async () => {
		failWith(429, { code: 'rate_limited', message: 'slow down' }, { 'retry-after': '840' });
		const error = await caught(api.login({ login: 'mira', password: 'wrong' }));
		expect(error.message).toBe('Too many attempts. Try again in 14 minutes.');
	});

	test('a body that is not an API error still fails with the status', async () => {
		reply = () => new Response('<html>Bad gateway</html>', { status: 502 });
		const error = await caught(api.tokens(here));
		expect(error.status).toBe(502);
		expect(error.message).toContain('502');
	});

	test('an unreachable server fails as a network error', async () => {
		reply = () => {
			throw new TypeError('fetch failed');
		};
		const error = await caught(api.repos(1));
		expect(error.code).toBe('network');
	});
});

describe('signing in again', () => {
	test('a session lost mid-form sends the user to sign in and back to where they were', async () => {
		failWith(401, { code: 'unauthenticated', message: 'sign in' });
		await caught(api.revokeToken(7));
		expect(navigations).toEqual(['/login?next=%2Fsettings%2Ftokens%3Ftab%3D1']);
	});

	test('a session lost while loading a page redirects that load to sign in instead of navigating', async () => {
		failWith(401, { code: 'unauthenticated', message: 'sign in' });
		const thrown: unknown = await api
			.keys(new URL('http://kibotos.test/settings/keys?tab=2'))
			.catch((error: unknown) => error);
		expect(isRedirect(thrown) && thrown.location).toBe('/login?next=%2Fsettings%2Fkeys%3Ftab%3D2');
		expect(navigations).toEqual([]);
	});

	test('wrong credentials and an anonymous viewer stay on the page', async () => {
		failWith(401, { code: 'bad_credentials', message: 'nope' });
		expect((await caught(api.login({ login: 'mira', password: 'x' }))).message).toBe(
			'That username or password is wrong.'
		);
		failWith(401, { code: 'unauthenticated', message: 'sign in' });
		await caught(api.viewer());
		expect(navigations).toEqual([]);
	});
});

describe('pipelines', () => {
	test('list links filter by ref and leave page one out of the URL', () => {
		expect(pipelinesHref('mira', 'dotfiles')).toBe('/mira/dotfiles/pipelines');
		const link = new URL(
			pipelinesHref('mira', 'dotfiles', { ref: 'refs/heads/feature/x', page: 2 }),
			'http://kibotos.test'
		);
		expect([...link.searchParams]).toEqual([
			['ref', 'refs/heads/feature/x'],
			['page', '2']
		]);
		expect(pipelineQuery(new URL('http://kibotos.test/p?ref=%20&page=0'))).toEqual({
			ref: undefined,
			page: 1
		});
		expect(pipelineHref('mira', 'dotfiles', 12)).toBe('/mira/dotfiles/pipelines/12');
		expect(pipelineHref('mira', 'dotfiles', 12, 40)).toBe('/mira/dotfiles/pipelines/12/jobs/40');
	});

	test('pipeline, job log and runner calls use their own paths', async () => {
		reply = () => Response.json({});
		await api.pipelines('mira', 'dotfiles', { ref: 'refs/heads/main', page: 1 });
		await api.pipeline('mira', 'dotfiles', 12);
		await api.runPipeline('mira', 'dotfiles', { branch: 'main' });
		await api.runPipeline('mira', 'dotfiles', { pull: 3 });
		await api.cancelPipeline('mira', 'dotfiles', 12);
		await api.retryPipeline('mira', 'dotfiles', 12);
		await api.jobLog('mira', 'dotfiles', 40, -1);
		await api.runners(here);
		await api.createRunner({ name: 'build-1' });
		reply = () => new Response(null, { status: 204 });
		await api.deleteRunner(5);
		expect(
			requests.map(({ method, url }) => `${method} ${new URL(url).pathname}${new URL(url).search}`)
		).toEqual([
			'GET /api/v1/repos/mira/dotfiles/pipelines?ref=refs%2Fheads%2Fmain&page=1',
			'GET /api/v1/repos/mira/dotfiles/pipelines/12',
			'POST /api/v1/repos/mira/dotfiles/pipelines',
			'POST /api/v1/repos/mira/dotfiles/pipelines',
			'POST /api/v1/repos/mira/dotfiles/pipelines/12/cancel',
			'POST /api/v1/repos/mira/dotfiles/pipelines/12/retry',
			'GET /api/v1/repos/mira/dotfiles/jobs/40/log?after=-1&limit=1000',
			'GET /api/v1/admin/runners',
			'POST /api/v1/admin/runners',
			'DELETE /api/v1/admin/runners/5'
		]);
		expect(await requests[3]?.json()).toEqual({ pull: 3 });
		expect(requests[4]?.headers.get('x-kibotos-csrf')).toBe('1');
	});

	test('a finished pipeline refuses cancel and a taken runner name lands on the name field', async () => {
		failWith(409, { code: 'finished', message: 'finished' });
		expect((await caught(api.cancelPipeline('mira', 'dotfiles', 12))).message).toBe(
			'This pipeline has already finished.'
		);
		failWith(409, { code: 'runner_exists', message: 'exists' });
		expect((await caught(api.createRunner({ name: 'build-1' }))).field).toBe('name');
	});

	test('a streamed chunk is read from its {seq, text} body, and anything else is refused', () => {
		expect(streamedChunk('{"seq":7,"text":"$ make\\n"}')).toEqual({ seq: 7, text: '$ make\n' });
		expect(streamedChunk('start\nend')).toBeUndefined();
		expect(streamedChunk('{"seq":"7","text":"x"}')).toBeUndefined();
		expect(streamedChunk('{"seq":7}')).toBeUndefined();
	});

	test('a streamed status is read from its {status} body, and unknown words are dropped', () => {
		expect(streamedStatus('{"status":"canceled"}')).toBe('canceled');
		expect(streamedStatus('succeeded')).toBeUndefined();
		expect(streamedStatus('{"status":"exploded"}')).toBeUndefined();
		expect(streamedStatus('{"status":"toString"}')).toBeUndefined();
	});
});
