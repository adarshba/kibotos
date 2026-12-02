import { expect, test, type Browser, type BrowserContext, type Page } from '@playwright/test';
import {
	CSRF,
	ORIGIN,
	SSH_BIND,
	createRepo,
	createToken,
	sandbox,
	signUp,
	unique
} from './fixtures.ts';

test.describe.configure({ mode: 'serial', timeout: 90_000 });

type Person = { username: string; context: BrowserContext; page: Page };

type Matcher = { kind: 'any' } | { kind: 'branch' | 'pattern'; value: string };

let alice: Person;
let bob: Person;
let carol: Person;
let name = '';
const box = sandbox();

const join = async (browser: Browser, prefix: string): Promise<Person> => {
	const context = await browser.newContext();
	const username = await signUp(context.request, unique(prefix));
	return { username, context, page: await context.newPage() };
};

const repoPath = (path = '') => `/${alice.username}/${name}${path}`;
const apiPath = (path: string) => `/api/v1/repos/${alice.username}/${name}${path}`;

const remote = (person: Person, token: string) => {
	const url = new URL(`/${alice.username}/${name}.git`, ORIGIN);
	url.username = person.username;
	url.password = token;
	return url.toString();
};

const work = (dir: string) => ({
	sync: (branch = 'main') => {
		box.ok(['fetch', '--quiet', 'origin'], box.dir(dir));
		box.ok(['switch', '--quiet', '--force-create', branch, `origin/${branch}`], box.dir(dir));
	},
	branch: (branch: string) => {
		box.ok(['fetch', '--quiet', 'origin'], box.dir(dir));
		box.ok(['switch', '--quiet', '--force-create', branch, 'origin/main'], box.dir(dir));
	},
	commit: (file: string, body: string, message: string) => {
		box.write(dir, file, body);
		box.commitAll(dir, message);
	},
	push: (...args: string[]) => box.git(['push', '--quiet', ...args], box.dir(dir))
});

const alices = work('alice');
const bobs = work('bob');
const carols = work('carol');

const refused = (done: ReturnType<typeof box.git>, reason: string) => {
	expect(done.status, done.stderr).not.toBe(0);
	expect(done.stderr).toContain(reason);
};

const landed = (done: ReturnType<typeof box.git>) => expect(done.status, done.stderr).toBe(0);

const restrict = async (matcher: Matcher, kind: string) => {
	const response = await alice.context.request.post(apiPath('/branch-permissions'), {
		headers: CSRF,
		data: { matcher, kind }
	});
	expect(response.status()).toBe(201);
	return ((await response.json()) as { id: number }).id;
};

const unrestrict = async (id: number) => {
	const response = await alice.context.request.delete(apiPath(`/branch-permissions/${id}`), {
		headers: CSRF
	});
	expect(response.status()).toBe(204);
};

const openPull = async (person: Person, source: string, title: string) => {
	const response = await person.context.request.post(apiPath('/pulls'), {
		headers: CSRF,
		data: { title, source, target: 'main' }
	});
	expect(response.status()).toBe(201);
	return ((await response.json()) as { number: number }).number;
};

const approve = async (person: Person, number: number) => {
	const response = await person.context.request.put(apiPath(`/pulls/${number}/review`), {
		headers: CSRF,
		data: { state: 'approved' }
	});
	expect(response.status()).toBe(200);
};

const mainSubject = async () => {
	const response = await alice.context.request.get(apiPath('/commits?ref=main&page=1'));
	expect(response.status()).toBe(200);
	return ((await response.json()) as { commits: { subject: string }[] }).commits[0]?.subject;
};

const checks = (page: Page) => page.getByRole('list', { name: 'Merge checks' });

const mergeButton = (page: Page) => page.getByRole('button', { name: 'Merge', exact: true });

const settingsLink = (page: Page, label: string) =>
	page.getByRole('navigation', { name: 'Repository settings' }).getByRole('link', { name: label });

test.beforeAll(async ({ browser }) => {
	[alice, bob, carol] = await Promise.all(
		['alice', 'bob', 'carol'].map((prefix) => join(browser, prefix))
	);
	name = unique('rules');
	await createRepo(alice.context.request, name);
	for (const person of [bob, carol]) {
		const added = await alice.context.request.put(apiPath(`/collaborators/${person.username}`), {
			headers: CSRF,
			data: { role: 'developer' }
		});
		expect(added.ok()).toBe(true);
	}

	for (const [person, dir] of [
		[alice, 'alice'],
		[bob, 'bob'],
		[carol, 'carol']
	] as const) {
		box.ok([
			'clone',
			'--quiet',
			remote(person, await createToken(person.page, 'Read and write repositories')),
			dir
		]);
		box.ok(['symbolic-ref', 'HEAD', 'refs/heads/main'], box.dir(dir));
	}
	alices.commit('README.md', '# Rules\n', 'Start');
	landed(alices.push('origin', 'main'));
	alices.branch('release/1');
	landed(alices.push('origin', 'release/1'));

	const added = await bob.context.request.post('/api/v1/user/keys', {
		headers: CSRF,
		data: { title: 'e2e', key: box.keygen('id_ed25519') }
	});
	expect(added.status()).toBe(201);
	box.ok(
		['remote', 'add', 'ssh', `ssh://git@${SSH_BIND}/${alice.username}/${name}.git`],
		box.dir('bob')
	);
});

test.afterAll(async () => {
	for (const person of [alice, bob, carol]) await person.context.close();
});

test('read-only main refuses bob over HTTP and SSH while carol, exempt, still pushes', async () => {
	const { page } = alice;
	await page.goto(repoPath('/settings'));
	await settingsLink(page, 'Branch permissions').click();
	await expect(page).toHaveURL(repoPath('/settings/branch-permissions'));
	await expect(page.getByText('No branch is protected yet.')).toBeVisible();

	await page.getByLabel('Branches: Branch name').fill('main');
	await expect(page.getByRole('list', { name: 'Matching refs' })).toHaveText('main');
	await page.getByRole('radio', { name: /Prevent all changes/ }).check();
	await page.getByRole('checkbox', { name: carol.username }).check();
	await page.getByRole('button', { name: 'Add restriction' }).click();

	const rules = page.getByRole('list', { name: 'Branch permissions' });
	await expect(rules.getByRole('listitem')).toHaveCount(1);
	await expect(rules).toContainText('Prevent all changes on main');
	await expect(rules).toContainText(`Except ${carol.username}`);

	await page.goto(repoPath('/branches'));
	await expect(page.getByTitle('Prevent all changes')).toBeVisible();

	bobs.sync();
	bobs.commit('bob.txt', 'bob\n', 'Bob writes main');
	refused(bobs.push('origin', 'main'), 'main is read-only');
	refused(bobs.push('ssh', 'main'), 'main is read-only');

	carols.sync();
	carols.commit('carol.txt', 'carol\n', 'Carol writes main');
	landed(carols.push('origin', 'main'));
	expect(await mainSubject()).toBe('Carol writes main');

	await page.goto(repoPath('/settings/branch-permissions'));
	await page.getByRole('button', { name: 'Delete Prevent all changes on main' }).click();
	await page.getByRole('button', { name: 'Delete restriction' }).click();
	await expect(page.getByText('No branch is protected yet.')).toBeVisible();
});

test('no deletion on release/* refuses deleting release/1 and keeps it listed', async () => {
	const id = await restrict({ kind: 'pattern', value: 'release/*' }, 'no_deletes');
	bobs.sync();
	refused(bobs.push('origin', ':release/1'), "can't be deleted");

	await alice.page.goto(repoPath('/branches'));
	await expect(alice.page.getByRole('link', { name: 'release/1', exact: true })).toBeVisible();
	await expect(alice.page.getByTitle('Prevent deletion')).toBeVisible();
	await unrestrict(id);
});

test('fast-forward only on main refuses a rewritten history and accepts a fast-forward', async () => {
	const id = await restrict({ kind: 'branch', value: 'main' }, 'fast_forward_only');
	bobs.sync();
	box.ok(['commit', '--quiet', '--amend', '--message', 'Rewritten'], box.dir('bob'));
	refused(bobs.push('--force', 'origin', 'main'), "can't be rewritten");

	bobs.sync();
	bobs.commit('bob.txt', 'bob\n', 'Bob fast-forwards main');
	landed(bobs.push('origin', 'main'));
	expect(await mainSubject()).toBe('Bob fast-forwards main');
	await unrestrict(id);
});

test('pull-request-only main refuses a direct push and accepts the merge of a pull request', async () => {
	const id = await restrict({ kind: 'branch', value: 'main' }, 'pull_request_only');
	bobs.sync();
	bobs.commit('direct.txt', 'direct\n', 'Bob skips review');
	refused(bobs.push('origin', 'main'), 'takes changes only through pull requests');

	bobs.branch('reviewed');
	bobs.commit('reviewed.txt', 'reviewed\n', 'Bob asks for review');
	landed(bobs.push('origin', 'reviewed'));
	const number = await openPull(bob, 'reviewed', 'Reviewed change');

	const { page } = alice;
	await page.goto(repoPath(`/pulls/${number}`));
	await mergeButton(page).click();
	await expect(page.getByRole('status').filter({ hasText: 'Merged' })).toBeVisible();
	expect(await mainSubject()).toBe(`Merge pull request #${number} from reviewed`);
	await unrestrict(id);
});

test('default reviewers are added to a new pull request and gate its merge', async () => {
	const { page } = alice;
	await page.goto(repoPath('/settings'));
	await settingsLink(page, 'Default reviewers').click();
	await expect(page.getByLabel('Target branch: Branch name')).toHaveValue('main');
	await page.getByRole('checkbox', { name: bob.username }).check();
	await page.getByRole('checkbox', { name: carol.username }).check();
	await page.getByLabel('Required approvals').fill('2');
	await page.getByRole('button', { name: 'Add default reviewers' }).click();
	const conditions = page.getByRole('list', { name: 'Default reviewers' });
	await expect(conditions).toContainText('From any branch into main');
	await expect(conditions).toContainText('2 of them must approve before a merge');

	alices.branch('defaults');
	alices.commit('defaults.txt', 'defaults\n', 'Ask the defaults');
	landed(alices.push('origin', 'defaults'));
	const number = await openPull(alice, 'defaults', 'Needs both reviewers');

	await page.goto(repoPath(`/pulls/${number}`));
	const reviewers = page.getByRole('region', { name: 'Reviewers' });
	await expect(reviewers.getByRole('link', { name: bob.username })).toBeVisible();
	await expect(reviewers.getByRole('link', { name: carol.username })).toBeVisible();
	await expect(checks(page)).toContainText(
		`0 of 2 default reviewers approved: ${bob.username}, ${carol.username}`
	);
	await expect(mergeButton(page)).toBeDisabled();

	await approve(bob, number);
	await approve(carol, number);
	await page.reload();
	await expect(checks(page)).toContainText('2 of 2 default reviewers approved');
	await expect(mergeButton(page)).toBeEnabled();

	await page.goto(repoPath('/settings/default-reviewers'));
	await page.getByRole('button', { name: /^Delete reviewers from any branch into main/ }).click();
	await page.getByRole('button', { name: 'Delete condition' }).click();
	await expect(page.getByText('No default reviewers yet.')).toBeVisible();
});

test('a merge asked to delete a source branch that may not be deleted keeps it and says why', async () => {
	const id = await restrict({ kind: 'branch', value: 'feature' }, 'no_deletes');
	bobs.branch('feature');
	bobs.commit('feature.txt', 'feature\n', 'Bob adds a feature');
	landed(bobs.push('origin', 'feature'));
	const number = await openPull(bob, 'feature', 'A feature');

	const { page } = alice;
	await page.goto(repoPath(`/pulls/${number}`));
	await page.getByRole('checkbox', { name: /Delete source branch/ }).check();
	await mergeButton(page).click();
	const merged = page.getByRole('status').filter({ hasText: 'Merged' });
	await expect(merged).toBeVisible();
	await expect(merged).toContainText('feature was kept');

	await page.goto(repoPath('/branches'));
	await expect(page.getByRole('link', { name: 'feature', exact: true })).toBeVisible();
	await unrestrict(id);
});

test('an exempt user removed from the repository can still be unticked from the restriction', async ({
	browser
}) => {
	const dave = await join(browser, 'dave');
	const collaborator = apiPath(`/collaborators/${dave.username}`);
	const added = await alice.context.request.put(collaborator, {
		headers: CSRF,
		data: { role: 'developer' }
	});
	expect(added.ok()).toBe(true);
	const created = await alice.context.request.post(apiPath('/branch-permissions'), {
		headers: CSRF,
		data: { matcher: { kind: 'branch', value: 'main' }, kind: 'read_only', exempt: [dave.username] }
	});
	expect(created.status()).toBe(201);
	const id = ((await created.json()) as { id: number }).id;
	const removed = await alice.context.request.delete(collaborator, { headers: CSRF });
	expect(removed.status()).toBe(204);

	const { page } = alice;
	await page.goto(repoPath('/settings/branch-permissions'));
	const rules = page.getByRole('list', { name: 'Branch permissions' });
	await expect(rules).toContainText(`Except ${dave.username}`);
	await page.getByRole('button', { name: 'Edit Prevent all changes on main' }).click();
	const exempt = page.getByRole('checkbox', { name: `${dave.username} (not a member)` });
	await expect(exempt).toBeChecked();
	await exempt.uncheck();
	await expect(exempt).not.toBeChecked();
	await page.getByRole('button', { name: 'Save' }).click();
	await expect(rules).toContainText('Applies to everyone, owners included');
	await unrestrict(id);
	await dave.context.close();
});
