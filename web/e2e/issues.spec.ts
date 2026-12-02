import { expect, test, type Browser, type BrowserContext, type Page } from '@playwright/test';
import { CSRF, ORIGIN, RECEIVER, createRepo, received, signUp, unique } from './fixtures.ts';

test.describe.configure({ mode: 'serial', timeout: 60_000 });

type Person = { username: string; context: BrowserContext; page: Page };

let alice: Person;
let bob: Person;
let carol: Person;
let dave: Person;
let name = '';

const join = async (browser: Browser, prefix: string): Promise<Person> => {
	const context = await browser.newContext();
	const username = await signUp(context.request, unique(prefix));
	return { username, context, page: await context.newPage() };
};

test.beforeAll(async ({ browser }) => {
	[alice, bob, carol, dave] = await Promise.all(
		['alice', 'bob', 'carol', 'dave'].map((prefix) => join(browser, prefix))
	);
	name = unique('tracker');
	await createRepo(alice.context.request, name);
});

test.afterAll(async () => {
	for (const person of [alice, bob, carol, dave]) await person.context.close();
});

const repoPath = (path = '') => `/${alice.username}/${name}${path}`;
const apiPath = (path: string) => `/api/v1/repos/${alice.username}/${name}${path}`;

const issuesTab = (page: Page) =>
	page.getByRole('navigation', { name: 'Repository' }).getByRole('link', { name: /^Issues/ });

const rows = (page: Page) => page.getByRole('list', { name: 'Issues' }).locator(':scope > li');

const activity = (page: Page) => page.getByRole('list', { name: 'Activity' });

test('the owner adds collaborators, labels and a milestone to an empty tracker', async () => {
	const { page } = alice;
	await page.goto(repoPath());
	await issuesTab(page).click();
	await expect(page).toHaveURL(repoPath('/issues'));
	await expect(page.getByText('No issues yet')).toBeVisible();

	await page.goto(repoPath('/settings'));
	for (const [person, role] of [
		[bob, 'Developer'],
		[carol, 'Reporter']
	] as const) {
		await page.getByLabel('Username').fill(person.username);
		await page.getByLabel('Role', { exact: true }).selectOption({ label: role });
		await page.getByRole('button', { name: 'Add collaborator' }).click();
		await expect(page.getByRole('link', { name: person.username })).toBeVisible();
	}
	await page.getByLabel('Username').fill(unique('nobody'));
	await page.getByRole('button', { name: 'Add collaborator' }).click();
	await expect(page.getByText(/There is no user called/)).toBeVisible();

	await page.goto(repoPath('/issues/labels'));
	await expect(page.getByText('This repository has no labels yet.')).toBeVisible();
	for (const label of ['bug', 'feature']) {
		await page.getByLabel('Name').fill(label);
		await page.getByRole('button', { name: 'Create label' }).click();
		await expect(page.getByRole('link', { name: label, exact: true })).toBeVisible();
	}
	await page.getByLabel('Name').fill('bug');
	await page.getByRole('button', { name: 'Create label' }).click();
	await expect(page.getByText('already has a label with that name')).toBeVisible();

	await page.getByRole('link', { name: 'Milestones' }).click();
	await expect(page.getByText('There are no open milestones.')).toBeVisible();
	await page.getByLabel('Title').fill('v1');
	await page.getByRole('button', { name: 'Create milestone' }).click();
	await expect(page.getByRole('link', { name: 'v1', exact: true })).toBeVisible();
});

test('a reporter previews markdown, opens #1 and the tab counts it', async () => {
	const { page } = carol;
	await page.goto(repoPath('/issues'));
	await page.getByRole('link', { name: 'New issue' }).click();
	await page.getByLabel('Title').fill('Crash on push');
	await page.getByRole('tab', { name: 'Preview' }).click();
	await expect(page.getByRole('tabpanel')).toHaveText('Nothing to preview.');
	await expect(page.getByRole('alert')).toHaveCount(0);
	await page.getByRole('tab', { name: 'Write' }).click();
	await page.getByLabel('Description (optional)').fill('It **crashes** every time');
	await page.getByRole('tab', { name: 'Preview' }).click();
	await expect(page.getByRole('tabpanel').locator('strong')).toHaveText('crashes');
	await expect(page.getByRole('group', { name: 'Labels' })).toHaveCount(0);
	await page.getByRole('button', { name: 'Open issue' }).click();

	await expect(page).toHaveURL(repoPath('/issues/1'));
	await expect(page.getByRole('heading', { name: 'Crash on push #1' })).toBeVisible();
	await expect(page.getByRole('article', { name: 'Description' }).locator('strong')).toHaveText(
		'crashes'
	);
	await expect(issuesTab(page)).toHaveText(/Issues\s*1/);
});

test('#N and @name link only to things that exist, and the target records the reference', async () => {
	const { page } = bob;
	await page.goto(repoPath('/issues/new'));
	await page.getByLabel('Title').fill('Push hangs');
	await page.getByLabel('Description (optional)').fill(`dup of #1, cc @${carol.username}, see #99`);
	await page.getByRole('button', { name: 'Open issue' }).click();
	await expect(page).toHaveURL(repoPath('/issues/2'));

	const body = page.getByRole('article', { name: 'Description' });
	await expect(body.getByRole('link', { name: '#1' })).toHaveAttribute(
		'href',
		repoPath('/issues/1')
	);
	await expect(body.getByRole('link', { name: '#99' })).toHaveCount(0);
	await expect(body).toContainText('#99');

	await page.goto(repoPath('/issues/1'));
	await expect(activity(page)).toContainText('referenced from #2');

	await page.goto(repoPath('/issues/2'));
	await body.getByRole('link', { name: `@${carol.username}` }).click();
	await expect(page).toHaveURL(`/${carol.username}`);
	await expect(page.getByRole('heading', { name: carol.username, level: 1 })).toBeVisible();
});

test('a developer triages #1 and the list row shows it', async () => {
	const { page } = bob;
	const assignee = carol.username;
	await page.goto(repoPath('/issues/1'));

	await page.getByText('Edit labels').click();
	await page.getByRole('group', { name: 'Labels' }).getByRole('checkbox', { name: 'bug' }).check();
	await expect(activity(page)).toContainText('added bug label');

	await page.getByText('Edit assignees').click();
	await page.getByRole('group', { name: 'Assignees' }).getByLabel(assignee).check();
	await expect(activity(page)).toContainText(`assigned ${assignee}`);

	await page.getByRole('combobox', { name: 'Milestone' }).selectOption({ label: 'v1' });
	await expect(activity(page)).toContainText('added this to milestone v1');

	await page.getByLabel('Add a comment').fill('Looking into it');
	await page.getByRole('button', { name: 'Comment', exact: true }).click();
	await expect(activity(page)).toContainText('Looking into it');

	await page.goto(repoPath('/issues'));
	const first = rows(page).filter({ hasText: 'Crash on push' });
	await expect(first.getByRole('link', { name: 'bug' })).toBeVisible();
	await expect(first.getByRole('list', { name: 'Assignees' })).toContainText(assignee);
	await expect(first.getByRole('link', { name: '1 comment' })).toBeVisible();
	await expect(first).toContainText('v1');
});

test('filters narrow the list, survive a reload and drive the counts', async () => {
	const { page } = alice;
	const titles = () => rows(page).getByRole('link', { name: /^(Crash on push|Push hangs)$/ });

	await page.goto(repoPath('/issues'));
	await expect(titles()).toHaveText(['Push hangs', 'Crash on push']);

	await page.getByLabel('Label').selectOption('bug');
	await expect(page).toHaveURL(repoPath('/issues?label=bug'));
	await expect(titles()).toHaveText(['Crash on push']);
	await page.reload();
	await expect(titles()).toHaveText(['Crash on push']);
	await expect(page.getByRole('link', { name: 'Open 1' })).toBeVisible();

	await page.goto(repoPath(`/issues?assignee=${carol.username}`));
	await expect(titles()).toHaveText(['Crash on push']);

	await page.goto(repoPath(`/issues?author=${bob.username}`));
	await expect(titles()).toHaveText(['Push hangs']);

	await page.goto(repoPath('/issues'));
	await page.getByRole('searchbox', { name: 'Search issues' }).fill('crash');
	await page.getByRole('button', { name: 'Search' }).click();
	await expect(page).toHaveURL(repoPath('/issues?q=crash'));
	await expect(titles()).toHaveText(['Crash on push']);
	await expect(page.getByRole('link', { name: 'Closed 0' })).toBeVisible();

	await page.goto(repoPath('/issues?label=feature'));
	await expect(page.getByText('No open issues match this search.')).toBeVisible();
});

test('an author edits, comments, closes and reopens her own issue but not others', async () => {
	const { page } = carol;
	await page.goto(repoPath('/issues/1'));

	await page.getByRole('button', { name: 'Edit title' }).click();
	await page.getByLabel('Title').fill('Crash on push over SSH');
	await page.getByRole('button', { name: 'Save' }).click();
	await expect(page.getByRole('heading', { name: 'Crash on push over SSH #1' })).toBeVisible();
	await expect(activity(page)).toContainText('changed the title from Crash on push to');

	await page.getByLabel('Add a comment').fill('Still happens');
	await page.getByRole('button', { name: 'Comment', exact: true }).click();
	const mine = activity(page).getByRole('listitem').filter({ hasText: 'Still happens' });
	await mine.getByRole('button', { name: 'Edit comment' }).click();
	await activity(page).getByLabel('Edit comment').fill('Still happens on 2.3');
	await activity(page).getByRole('button', { name: 'Save' }).click();
	const edited = activity(page).getByRole('listitem').filter({ hasText: 'Still happens on 2.3' });
	await expect(edited).toContainText('edited');

	await page.getByRole('button', { name: 'Close issue' }).click();
	await expect(page.getByText('Closed', { exact: true }).first()).toBeVisible();
	await expect(activity(page)).toContainText('closed this');
	await page.getByRole('button', { name: 'Reopen issue' }).click();
	await expect(activity(page)).toContainText('reopened this');

	await page.goto(repoPath('/issues/2'));
	await expect(page.getByRole('heading', { name: 'Push hangs #2' })).toBeVisible();
	await expect(page.getByRole('button', { name: 'Close issue' })).toHaveCount(0);
	await expect(page.getByRole('button', { name: 'Edit title' })).toHaveCount(0);
	const refused = await carol.context.request.patch(apiPath('/issues/2'), {
		headers: CSRF,
		data: { state: 'closed' }
	});
	expect(refused.status()).toBe(403);

	const owner = alice.page;
	await owner.goto(repoPath('/issues/1'));
	const bobs = activity(owner).getByRole('listitem').filter({ hasText: 'Looking into it' });
	await bobs.getByRole('button', { name: 'Delete comment' }).click();
	await bobs.getByRole('button', { name: 'Delete comment' }).click();
	await expect(activity(owner)).not.toContainText('Looking into it');
});

test('reporters can’t manage labels, outsiders see nothing, and anonymous readers must sign in', async ({
	browser
}) => {
	const { page } = carol;
	await page.goto(repoPath('/issues/labels'));
	await expect(page.getByRole('link', { name: 'bug', exact: true })).toBeVisible();
	await expect(page.getByRole('heading', { name: 'New label' })).toHaveCount(0);
	const refused = await carol.context.request.post(apiPath('/labels'), {
		headers: CSRF,
		data: { name: 'wontfix', color: '#56677a' }
	});
	expect(refused.status()).toBe(403);

	const outsider = dave.page;
	await outsider.goto(repoPath('/issues/1'));
	await expect(outsider.getByRole('heading', { name: '404' })).toBeVisible();
	const hidden = await dave.context.request.get(apiPath('/issues/1'));
	expect(hidden.status()).toBe(404);

	const published = await alice.context.request.patch(apiPath(''), {
		headers: CSRF,
		data: { visibility: 'public' }
	});
	expect(published.status()).toBe(200);
	const anonymous = await browser.newContext();
	const visitor = await anonymous.newPage();
	await visitor.goto(repoPath('/issues/1'));
	await expect(visitor.getByRole('heading', { name: 'Crash on push over SSH #1' })).toBeVisible();
	await expect(visitor.getByRole('link', { name: 'Sign in to comment' })).toBeVisible();
	await expect(visitor.getByLabel('Add a comment')).toHaveCount(0);
	await anonymous.close();
});

test('an outsider’s long-titled issue wraps on a phone and its author is one click to filter', async () => {
	const long = 'Panic at org.kibotos.server.api.issues.TimelineRendererFactory.renderDiscussion';
	const opened = await dave.context.request.post(apiPath('/issues'), {
		headers: CSRF,
		data: { title: `${long}WithReferences` }
	});
	expect(opened.status()).toBe(201);
	const { number } = (await opened.json()) as { number: number };
	const renamed = await dave.context.request.patch(apiPath(`/issues/${number}`), {
		headers: CSRF,
		data: { title: long }
	});
	expect(renamed.status()).toBe(200);

	const { page } = alice;
	await page.setViewportSize({ width: 400, height: 800 });
	const width = () => page.evaluate(() => document.documentElement.scrollWidth);

	await page.goto(repoPath('/issues'));
	await expect(rows(page).first()).toContainText(long);
	expect(await width()).toBeLessThanOrEqual(400);
	await rows(page).first().getByRole('link', { name: dave.username }).click();
	await expect(page).toHaveURL(repoPath(`/issues?author=${dave.username}&state=all`));
	await expect(page.getByRole('combobox', { name: 'Author' })).toHaveValue(dave.username);
	await expect(rows(page)).toHaveCount(1);

	await page.goto(repoPath(`/issues/${number}`));
	await expect(activity(page)).toContainText('changed the title from');
	expect(await width()).toBeLessThanOrEqual(400);
	await page.setViewportSize({ width: 1280, height: 720 });
});

test('a remote image in a comment loads through the image proxy, never from its host', async () => {
	const { page } = alice;
	const opened = await alice.context.request.post(apiPath('/issues'), {
		headers: CSRF,
		data: { title: 'Screenshot of the crash' }
	});
	expect(opened.status()).toBe(201);
	const { number } = (await opened.json()) as { number: number };
	const pixel = `/pixel-${unique('img')}.png`;
	const outside: string[] = [];
	const watch = (request: { url: () => string }) => {
		if (!request.url().startsWith(ORIGIN)) outside.push(request.url());
	};
	page.on('request', watch);

	await page.goto(repoPath(`/issues/${number}`));
	await page.getByLabel('Add a comment').fill(`![x](${RECEIVER}${pixel})`);
	await page.getByRole('button', { name: 'Comment', exact: true }).click();
	const image = activity(page).getByRole('img', { name: 'x' });
	await expect(image).toHaveAttribute('src', /^\/api\/v1\/image\?/);
	await expect
		.poll(() => image.evaluate((element: HTMLImageElement) => element.complete))
		.toBe(true);
	page.off('request', watch);

	expect(outside).toEqual([]);
	expect(await received(pixel)).toEqual([]);
});
