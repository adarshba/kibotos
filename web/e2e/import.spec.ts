import path from 'node:path';
import {
	expect,
	test,
	type APIRequestContext,
	type Browser,
	type BrowserContext,
	type Page
} from '@playwright/test';
import {
	ADMIN,
	BITBUCKET,
	ORIGIN,
	accountMenu,
	createToken,
	sandbox,
	signIn,
	signUp
} from './fixtures.ts';

test.describe.configure({ mode: 'serial', timeout: 180_000 });

type Person = { username: string; context: BrowserContext; page: Page };

type BitbucketUser = { name?: string; slug?: string; displayName?: string };

type BitbucketPull = {
	id: number;
	title: string;
	state: 'OPEN' | 'MERGED' | 'DECLINED';
	createdDate: number;
	author: { user: BitbucketUser };
	fromRef: { repository: { id: number } };
	toRef: { repository: { id: number } };
};

type Counts = { open: number; merged: number; declined: number };

const STATES = { OPEN: 'Open', MERGED: 'Merged', DECLINED: 'Declined' } as const;

const box = sandbox();
const seen: string[] = [];
let admin: Person;
let alice: Person;
let bob: Person;
let firstJob = '';

const bitbucket = async <T>(rest: string) => {
	const response = await fetch(`${BITBUCKET.url}/rest/api/1.0${rest}`, {
		headers: { authorization: `Bearer ${BITBUCKET.token}` }
	});
	expect(response.status, rest).toBe(200);
	return (await response.json()) as T;
};

const watch = (context: BrowserContext) =>
	context.on('response', (response) => {
		void response.text().then(
			(body) => seen.push(body),
			() => undefined
		);
	});

const join = async (browser: Browser, username: string): Promise<Person> => {
	const context = await browser.newContext();
	await signUp(context.request, username);
	watch(context);
	return { username, context, page: await context.newPage() };
};

const jobStatus = (page: Page) =>
	page
		.getByRole('heading', { level: 2, name: /^Import of/ })
		.locator('xpath=following-sibling::*[1]');

const startImport = async (page: Page, token: string) => {
	await page.getByLabel('Bitbucket URL').fill(BITBUCKET.url);
	await page.getByLabel('Project key').fill(BITBUCKET.project);
	await page.getByLabel('Access token').fill(token);
	await page.getByRole('button', { name: 'Start import' }).click();
};

const tabCount = (page: Page, label: string) =>
	page
		.getByRole('navigation', { name: 'Item status' })
		.getByRole('link', { name: new RegExp(`^${label} \\d+$`) });

const pullCounts = async (request: APIRequestContext): Promise<Counts> => {
	const response = await request.get('/api/v1/repos/prj/app/pulls?state=all');
	expect(response.status()).toBe(200);
	const { open, merged, declined } = (await response.json()) as Counts;
	return { open, merged, declined };
};

test.beforeAll(async ({ browser }) => {
	const context = await browser.newContext();
	await signIn(context.request, ADMIN.username, ADMIN.password);
	watch(context);
	admin = { username: ADMIN.username, context, page: await context.newPage() };
	alice = await join(browser, 'alice');
	bob = await join(browser, 'bob');
});

test.afterAll(async () => {
	await Promise.all([admin, alice, bob].map((person) => person?.context.close()));
});

test('the admin imports a Bitbucket project and the report says what was skipped and why', async () => {
	const { page } = admin;
	await page.goto('/');
	await accountMenu(page, ADMIN.username).click();
	await page.getByRole('link', { name: 'Imports' }).click();
	await expect(page).toHaveURL(/\/admin\/imports$/);

	await startImport(page, BITBUCKET.token);
	await expect(page).toHaveURL(/\/admin\/imports\/\d+$/);
	firstJob = new URL(page.url()).pathname;
	await expect(jobStatus(page)).toHaveText('Succeeded', { timeout: 150_000 });
	await expect(page.getByRole('progressbar')).toHaveAttribute(
		'aria-valuenow',
		(await page.getByRole('progressbar').getAttribute('aria-valuemax')) ?? ''
	);
	await expect(tabCount(page, 'Failed')).toHaveCount(0);

	const items = page.getByRole('list', { name: 'Items' });
	await expect(items.getByRole('listitem').filter({ hasText: /group/i }).first()).toBeVisible();
	await expect(items.getByRole('listitem').filter({ hasText: /fork/i }).first()).toBeVisible();
	await expect(items.getByRole('link', { name: 'PRJ/app#1', exact: true })).toHaveAttribute(
		'href',
		'/prj/app/pulls/1'
	);
	seen.push(await page.content());
});

test('imported pull requests keep their numbers, states, authors and dates', async () => {
	const { page } = alice;
	const pulls = (
		await bitbucket<{ values: BitbucketPull[] }>(
			`/projects/${BITBUCKET.project}/repos/app/pull-requests?state=ALL&limit=100`
		)
	).values;
	expect(pulls.length).toBeGreaterThan(0);

	await page.goto('/prj/app/pulls?state=all');
	const list = page.getByRole('list', { name: 'Pull requests' });
	for (const pull of pulls) {
		const row = list.getByRole('listitem').filter({ hasText: `#${pull.id} ` });
		await expect(row.getByRole('link', { name: pull.title, exact: true })).toBeVisible();
		const fork = pull.fromRef.repository.id !== pull.toRef.repository.id;
		const state = pull.state === 'OPEN' && fork ? 'Declined' : STATES[pull.state];
		await expect(row.getByText(state, { exact: true }).first()).toBeAttached();
		const opened = await row.locator('time').first().getAttribute('datetime');
		expect(Date.parse(opened ?? '')).toBe(pull.createdDate);
		const { slug, displayName } = pull.author.user;
		const local = [alice, bob].find(({ username }) => slug === username);
		if (local)
			await expect(row.getByRole('link', { name: local.username, exact: true })).toBeVisible();
		else {
			const name = displayName ?? 'a deleted user';
			await expect(row).toContainText(`${name} on Bitbucket`);
			await expect(row.getByRole('link', { name, exact: true })).toHaveCount(0);
		}
	}

	await page.goto('/prj/app/pulls/1');
	const activity = page.getByRole('list', { name: 'Activity' });
	await expect(activity.getByText('replied').first()).toBeVisible();
	await expect(activity.getByText(/[\w./-]+:\d+/).first()).toBeVisible();
	await expect(
		activity.getByRole('list', { name: 'Tasks' }).getByRole('checkbox', { checked: false }).first()
	).toBeVisible();
	await expect(
		activity
			.getByRole('listitem')
			.filter({ hasText: /^\s*bob\s+approved this/ })
			.first()
	).toBeVisible();
	seen.push(await page.content());
});

test('branches and tags match Bitbucket and a clone has no Bitbucket pull request refs', async () => {
	const token = await createToken(alice.page, 'Read repositories');
	const repository = await bitbucket<{ links: { clone: { name: string; href: string }[] } }>(
		`/projects/${BITBUCKET.project}/repos/app`
	);
	const source = repository.links.clone.find(({ name }) => name === 'http')?.href ?? '';
	const kibotos = new URL('/prj/app.git', ORIGIN);
	kibotos.username = alice.username;
	kibotos.password = token;
	const bearer = ['-c', `http.extraHeader=Authorization: Bearer ${BITBUCKET.token}`];

	const refs = (output: string) =>
		output
			.trim()
			.split('\n')
			.map((line) => line.split('\t'))
			.filter(([, name]) => name?.startsWith('refs/heads/') || name?.startsWith('refs/tags/'))
			.map(([sha, name]) => `${sha} ${name}`)
			.sort();
	const theirs = box.ok([...bearer, 'ls-remote', source]).stdout;
	const ours = box.ok(['ls-remote', kibotos.toString()]).stdout;
	expect(refs(ours)).toEqual(refs(theirs));
	expect(ours).not.toContain('refs/pull-requests/');
	expect(ours).not.toContain('refs/import/');

	box.ok([...bearer, 'clone', '--quiet', '--bare', source, 'theirs.git']);
	box.ok(['clone', '--quiet', '--mirror', kibotos.toString(), 'ours.git']);
	const history = (dir: string) =>
		box.ok(['rev-list', '--branches', '--tags'], path.join(box.home, dir)).stdout;
	expect(history('ours.git')).toBe(history('theirs.git'));
	expect(box.ok(['for-each-ref', '--format=%(refname)'], box.dir('ours.git')).stdout).not.toContain(
		'refs/pull-requests/'
	);
});

test('running the import again changes nothing', async () => {
	const { page } = admin;
	const before = await pullCounts(alice.context.request);

	await page.goto('/admin/imports');
	await page
		.getByRole('listitem')
		.getByRole('link', { name: /^Run again/ })
		.first()
		.click();
	await expect(page.getByLabel('Bitbucket URL')).toHaveValue(BITBUCKET.url);
	await expect(page.getByLabel('Project key')).toHaveValue(BITBUCKET.project);
	await expect(page.getByLabel('Access token')).toHaveValue('');
	await expect(page.getByLabel('Access token')).toBeFocused();
	await page.getByLabel('Access token').fill(BITBUCKET.token);
	await page.getByRole('button', { name: 'Start import' }).click();
	await expect(page).toHaveURL(/\/admin\/imports\/\d+$/);
	expect(new URL(page.url()).pathname).not.toBe(firstJob);
	await expect(jobStatus(page)).toHaveText('Succeeded', { timeout: 150_000 });

	const all = /\d+/.exec((await tabCount(page, 'All').textContent()) ?? '')?.[0];
	await expect(
		page
			.getByRole('navigation', { name: 'Item status' })
			.getByRole('link', { name: `Unchanged ${all ?? 'missing'}`, exact: true })
	).toBeVisible();
	expect(await pullCounts(alice.context.request)).toEqual(before);
	seen.push(await page.content());
});

test('a rejected token is reported on the token field and starts no import', async () => {
	const { page, context } = admin;
	const jobs = async () => {
		const response = await context.request.get('/api/v1/admin/imports');
		expect(response.status()).toBe(200);
		return ((await response.json()) as { imports: { id: number }[] }).imports.map(({ id }) => id);
	};
	const before = await jobs();
	expect(before.length).toBeGreaterThan(0);
	await page.goto('/admin/imports');

	await startImport(page, 'BBDC-not-the-right-token');
	await expect(page.getByLabel('Access token')).toHaveAccessibleDescription(
		/Bitbucket rejected this token \(401\)/
	);
	await expect(page.getByLabel('Access token')).toHaveValue('');
	expect(await jobs()).toEqual(before);
});

test('only the site admin can see imports, and the token never leaves the form', async () => {
	expect((await bob.context.request.get('/api/v1/admin/imports')).status()).toBe(403);
	await bob.page.goto('/admin/imports');
	await expect(bob.page.getByRole('heading', { name: '404' })).toBeVisible();

	await admin.page.goto(firstJob);
	await expect(jobStatus(admin.page)).toHaveText('Succeeded');
	seen.push(await admin.page.content());
	expect(seen.length).toBeGreaterThan(10);
	expect(seen.filter((body) => body.includes(BITBUCKET.token))).toEqual([]);
});
