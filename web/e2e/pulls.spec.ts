import { expect, test, type Browser, type BrowserContext, type Page } from '@playwright/test';
import { CSRF, ORIGIN, createRepo, createToken, sandbox, signUp, unique } from './fixtures.ts';

test.describe.configure({ mode: 'serial', timeout: 90_000 });

type Person = { username: string; context: BrowserContext; page: Page };

const LIB = ['pub fn greet() -> &str {', '    "hello"', '}', ''].join('\n');

let alice: Person;
let bob: Person;
let dave: Person;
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
	branch: (branch: string, from = 'main') => {
		box.ok(['fetch', '--quiet', 'origin'], box.dir(dir));
		box.ok(['switch', '--quiet', '--create', branch, `origin/${from}`], box.dir(dir));
	},
	commit: (file: string, body: string, message: string) => {
		box.write(dir, file, body);
		box.commitAll(dir, message);
	},
	push: (branch: string) => box.ok(['push', '--quiet', 'origin', branch], box.dir(dir))
});

const tab = (page: Page, label: RegExp) =>
	page.getByRole('navigation', { name: 'Pull request' }).getByRole('link', { name: label });

const checks = (page: Page) => page.getByRole('list', { name: 'Merge checks' });

const mergeButton = (page: Page) => page.getByRole('button', { name: 'Merge', exact: true });

const openPull = async (person: Person, source: string, title: string) => {
	const response = await person.context.request.post(apiPath('/pulls'), {
		headers: CSRF,
		data: { title, source, target: 'main' }
	});
	expect(response.status()).toBe(201);
	return ((await response.json()) as { number: number }).number;
};

const review = async (person: Person, number: number, state: 'approved' | 'needs_work') => {
	const response = await person.context.request.put(apiPath(`/pulls/${number}/review`), {
		headers: CSRF,
		data: { state }
	});
	expect(response.status()).toBe(200);
};

const mainCommits = async () => {
	const response = await alice.context.request.get(apiPath('/commits?ref=main&page=1'));
	expect(response.status()).toBe(200);
	return (
		(await response.json()) as {
			commits: {
				sha: string;
				subject: string;
				author: { name: string };
				committer: { name: string };
			}[];
		}
	).commits;
};

const alices = work('alice');
const bobs = work('bob');

test.beforeAll(async ({ browser }) => {
	[alice, bob, dave] = await Promise.all(
		['alice', 'bob', 'dave'].map((prefix) => join(browser, prefix))
	);
	name = unique('pulls');
	await createRepo(alice.context.request, name);
	const added = await alice.context.request.put(apiPath(`/collaborators/${bob.username}`), {
		headers: CSRF,
		data: { role: 'developer' }
	});
	expect(added.ok()).toBe(true);
	const checked = await alice.context.request.patch(apiPath(''), {
		headers: CSRF,
		data: { merge_checks: { required_approvals: 1, resolved_tasks: true, no_needs_work: true } }
	});
	expect(checked.status()).toBe(200);

	box.ok([
		'clone',
		'--quiet',
		remote(alice, await createToken(alice.page, 'Read and write repositories')),
		'alice'
	]);
	box.ok(['symbolic-ref', 'HEAD', 'refs/heads/main'], box.dir('alice'));
	alices.commit('src/lib.rs', LIB, 'Start');
	alices.commit('notes.txt', 'one\n', 'Add notes');
	alices.push('main');
	box.ok([
		'clone',
		'--quiet',
		remote(bob, await createToken(bob.page, 'Read and write repositories')),
		'bob'
	]);
});

test.afterAll(async () => {
	for (const person of [alice, bob, dave]) await person.context.close();
});

test('alice compares feature with main and opens #2 for bob, sharing numbers with issues', async () => {
	const { page } = alice;
	const issue = await alice.context.request.post(apiPath('/issues'), {
		headers: CSRF,
		data: { title: 'Greeting is too quiet' }
	});
	expect(issue.status()).toBe(201);

	alices.branch('feature');
	alices.commit('src/lib.rs', LIB.replace('"hello"', '"hello, world"'), 'Greet the world');
	alices.push('feature');

	await page.goto(repoPath('/pulls'));
	await expect(page.getByText('No pull requests yet')).toBeVisible();
	await page.getByRole('link', { name: 'New pull request' }).click();
	await page.getByLabel('Source').selectOption('feature');
	await expect(page).toHaveURL(repoPath('/pulls/new?source=feature&target=main'));
	await expect(page.getByRole('link', { name: 'Greet the world' })).toBeVisible();
	await expect(page.getByRole('heading', { name: 'src/lib.rs' })).toBeVisible();
	await expect(page.getByLabel('Title')).toHaveValue('Greet the world');
	await page.getByRole('checkbox', { name: bob.username }).check();
	await page.getByRole('button', { name: 'Open pull request' }).click();

	await expect(page).toHaveURL(repoPath('/pulls/2'));
	await expect(page.getByRole('heading', { name: 'Greet the world #2' })).toBeVisible();
	await expect(
		page
			.getByRole('navigation', { name: 'Repository' })
			.getByRole('link', { name: /^Pull requests/ })
	).toHaveText(/Pull requests\s*1/);

	await page.goto(repoPath('/issues/1'));
	await page.getByLabel('Add a comment').fill('Fixed by #2');
	await page.getByRole('button', { name: 'Comment', exact: true }).click();
	await expect(page.getByRole('link', { name: '#2' })).toHaveAttribute(
		'href',
		repoPath('/pulls/2')
	);
});

test('bob comments on a line, adds a task and marks needs work, which blocks the merge', async () => {
	const { page } = bob;
	await page.goto(repoPath('/pulls/2'));
	await tab(page, /^Diff/).click();
	await page.getByRole('button', { name: 'Comment on new line 2 of src/lib.rs' }).click();
	await page.getByRole('textbox', { name: 'Comment on src/lib.rs:2' }).fill('Why the comma?');
	await page.getByRole('button', { name: 'Comment', exact: true }).click();
	await expect(page.getByText('Why the comma?')).toBeVisible();
	await page.getByRole('button', { name: 'Add task to this comment' }).click();
	await page.getByLabel('New task').fill('Drop the comma');
	await page.getByRole('button', { name: 'Add task', exact: true }).click();
	await expect(page.getByRole('checkbox', { name: 'Drop the comma' })).toBeVisible();

	await tab(page, /^Overview/).click();
	await page.getByRole('button', { name: 'Needs work' }).click();
	await expect(page.getByRole('button', { name: 'Needs work' })).toHaveAttribute(
		'aria-pressed',
		'true'
	);

	await alice.page.goto(repoPath('/pulls/2'));
	await expect(checks(alice.page)).toContainText('0 of 1 required approval');
	await expect(checks(alice.page)).toContainText('1 open task');
	await expect(checks(alice.page)).toContainText('1 reviewer marked needs work');
	await expect(mergeButton(alice.page)).toBeDisabled();
});

test('a push updates the pull request and outdates the comment on the rewritten line', async () => {
	alices.commit('src/lib.rs', LIB.replace('"hello"', '"hello world"'), 'Drop the comma');
	alices.push('feature');

	const { page } = alice;
	await page.goto(repoPath('/pulls/2'));
	await expect(page.getByRole('list', { name: 'Activity' })).toContainText('pushed 1 commit');
	await expect(page.getByText('Outdated')).toBeVisible();
	await expect(tab(page, /^Commits/)).toHaveText(/Commits\s*2/);
	await tab(page, /^Commits/).click();
	await expect(page.getByRole('link', { name: 'Drop the comma' })).toBeVisible();
	await expect(page.getByRole('link', { name: 'Greet the world' })).toBeVisible();
});

test('the author cannot approve; once bob approves and the task is resolved alice merges', async () => {
	const { page } = alice;
	await page.goto(repoPath('/pulls/2'));
	await expect(page.getByRole('button', { name: 'Approve' })).toHaveCount(0);
	const refused = await alice.context.request.put(apiPath('/pulls/2/review'), {
		headers: CSRF,
		data: { state: 'approved' }
	});
	expect(refused.status()).toBe(403);

	await page.getByRole('checkbox', { name: 'Drop the comma' }).check();
	await expect(checks(page)).toContainText('Every task is resolved');

	await bob.page.goto(repoPath('/pulls/2'));
	await bob.page.getByRole('button', { name: 'Approve' }).click();
	await expect(bob.page.getByRole('button', { name: 'Approve' })).toHaveAttribute(
		'aria-pressed',
		'true'
	);

	await page.reload();
	await expect(checks(page)).toContainText('1 of 1 required approval');
	await page.getByRole('checkbox', { name: /Delete source branch/ }).check();
	await mergeButton(page).click();
	await expect(page.getByRole('status').filter({ hasText: 'Merged' })).toBeVisible();

	expect((await mainCommits())[0]?.subject).toBe('Merge pull request #2 from feature');
	await page.goto(repoPath('/branches'));
	await expect(page.getByRole('link', { name: 'main', exact: true })).toBeVisible();
	await expect(page.getByRole('link', { name: 'feature', exact: true })).toHaveCount(0);
});

test('the merged pull request says what it merged and freezes its tasks but takes replies', async () => {
	const { page } = bob;
	await page.goto(repoPath('/pulls/2'));
	const main = page.getByRole('main');
	await expect(main).toContainText(`${alice.username} merged 2 commits into main from feature`);
	await expect(main).not.toContainText('wants to merge');
	await expect(page.getByRole('checkbox', { name: 'Drop the comma' })).toBeDisabled();
	await expect(page.getByRole('button', { name: 'Add task to this comment' })).toHaveCount(0);
	await expect(page.getByRole('button', { name: /^Delete task/ })).toHaveCount(0);
	await expect(page.getByRole('button', { name: /^Reply to/ }).first()).toBeVisible();

	const activity = await bob.context.request.get(apiPath('/pulls/2/activity'));
	const { items } = (await activity.json()) as {
		items: { kind: string; id?: number; body?: string }[];
	};
	const thread = items.find((item) => item.kind === 'comment' && item.body === 'Why the comma?');
	const refused = await bob.context.request.post(apiPath(`/pulls/2/comments/${thread?.id}/tasks`), {
		headers: CSRF,
		data: { body: 'Too late' }
	});
	expect(refused.status()).toBe(409);
	expect(((await refused.json()) as { error: { code: string } }).error.code).toBe('not_open');
});

test('squash keeps bob as author, fast-forward moves main, and a diverged branch is refused', async () => {
	alices.branch('diverged');
	alices.commit('diverged.txt', 'side\n', 'Side work');
	alices.push('diverged');

	bobs.branch('tidy');
	bobs.commit('notes.txt', 'one\ntwo\n', 'Add a note');
	bobs.commit('notes.txt', 'one\ntwo\nthree\n', 'Add another note');
	bobs.push('tidy');
	const squashed = await openPull(bob, 'tidy', 'Tidy the notes');
	await review(alice, squashed, 'approved');

	const { page } = alice;
	await page.goto(repoPath(`/pulls/${squashed}`));
	await page.getByRole('radio', { name: /Squash/ }).check();
	await expect(page.getByLabel('Commit message')).toHaveValue(/^Tidy the notes \(#\d+\)/);
	await mergeButton(page).click();
	await expect(page.getByRole('status').filter({ hasText: 'Merged' })).toBeVisible();
	const [squash, before] = await mainCommits();
	expect(squash?.subject).toBe(`Tidy the notes (#${squashed})`);
	expect(squash?.author.name).toBe(bob.username);
	expect(squash?.committer.name).toBe(alice.username);
	expect(before?.subject).toBe('Merge pull request #2 from feature');

	alices.branch('forward');
	alices.commit('forward.txt', 'ahead\n', 'Step forward');
	alices.push('forward');
	const forward = await openPull(alice, 'forward', 'Step forward');
	await review(bob, forward, 'approved');
	await page.goto(repoPath(`/pulls/${forward}`));
	await page.getByRole('radio', { name: /Fast-forward/ }).check();
	await mergeButton(page).click();
	await expect(page.getByRole('status').filter({ hasText: 'Merged' })).toBeVisible();
	const head = box.ok(['rev-parse', 'HEAD'], box.dir('alice')).stdout.trim();
	expect((await mainCommits())[0]?.sha).toBe(head);

	const diverged = await openPull(alice, 'diverged', 'Side work');
	await review(bob, diverged, 'approved');
	await page.goto(repoPath(`/pulls/${diverged}`));
	await page.getByRole('radio', { name: /Fast-forward/ }).check();
	await mergeButton(page).click();
	await expect(page.getByRole('alert')).toContainText('Fast-forward isn’t possible');
});

test('a pull request that edits the same line as main lists the conflict and cannot merge', async () => {
	alices.branch('clash');
	alices.commit('notes.txt', 'uno\n', 'Translate the notes');
	alices.push('clash');
	alices.branch('tweak');
	alices.commit('notes.txt', 'ONE\ntwo\nthree\n', 'Shout the notes');
	box.ok(['push', '--quiet', 'origin', 'tweak:main'], box.dir('alice'));

	const clash = await openPull(alice, 'clash', 'Translate the notes');
	await review(bob, clash, 'approved');
	const { page } = alice;
	await page.goto(repoPath(`/pulls/${clash}`));
	await expect(page.getByRole('note').filter({ hasText: 'conflict' })).toContainText('notes.txt');
	await expect(checks(page)).toContainText('Conflicts with main');
	await expect(mergeButton(page)).toBeDisabled();
});

test('alice declines a pull request and reopens it', async () => {
	alices.branch('maybe');
	alices.commit('maybe.txt', 'perhaps\n', 'Maybe');
	alices.push('maybe');
	const maybe = await openPull(alice, 'maybe', 'Maybe later');
	const { page } = alice;
	await page.goto(repoPath(`/pulls/${maybe}`));
	await page.getByRole('button', { name: 'Decline pull request' }).click();
	await expect(page.getByRole('list', { name: 'Activity' })).toContainText('declined this');
	await expect(page.getByRole('main')).toContainText(
		`${alice.username} wanted to merge maybe into main · declined`
	);
	await page.goto(repoPath('/pulls?state=declined'));
	await expect(page.getByRole('link', { name: 'Maybe later' })).toBeVisible();

	await page.getByRole('link', { name: 'Maybe later' }).click();
	await page.getByRole('button', { name: 'Reopen pull request' }).click();
	await expect(page.getByRole('list', { name: 'Activity' })).toContainText('reopened this');
	await page.goto(repoPath('/pulls'));
	await expect(page.getByRole('link', { name: 'Maybe later' })).toBeVisible();
});

test('an outsider and a signed-out visitor see nothing of the private repository', async ({
	browser
}) => {
	for (const path of [repoPath('/pulls'), repoPath('/pulls/2')]) {
		await dave.page.goto(path);
		await expect(dave.page.getByRole('heading', { name: '404' })).toBeVisible();
	}
	expect((await dave.context.request.get(apiPath('/pulls/2'))).status()).toBe(404);
	expect((await dave.context.request.get(apiPath('/pulls'))).status()).toBe(404);

	const anonymous = await browser.newContext();
	const page = await anonymous.newPage();
	await page.goto(repoPath('/pulls/2'));
	await expect(page.getByRole('heading', { name: '404' })).toBeVisible();
	await anonymous.close();
});

test('on a phone an inline thread fits the screen and the list reads source into target', async () => {
	alices.branch('wide');
	alices.commit('wide.txt', `const wide = "${'x'.repeat(200)}";\n`, 'Add a wide line');
	alices.push('wide');
	const wide = await openPull(alice, 'wide', 'Wide line');
	const body = 'Split this constant into smaller pieces so the line reads well on a narrow screen.';
	const commented = await bob.context.request.post(apiPath(`/pulls/${wide}/comments`), {
		headers: CSRF,
		data: { body, anchor: { path: 'wide.txt', side: 'new', line: 1 } }
	});
	expect(commented.status()).toBe(201);

	const page = await bob.context.newPage();
	await page.setViewportSize({ width: 390, height: 844 });
	await page.goto(repoPath(`/pulls/${wide}/diff`));
	const thread = page.getByRole('article').filter({ hasText: body });
	for (const control of [
		thread.getByText(body),
		thread.getByRole('button', { name: 'Edit comment' }),
		thread.getByRole('button', { name: 'Delete comment' }),
		thread.getByRole('button', { name: /^Reply/ }),
		thread.getByRole('button', { name: 'Add task to this comment' })
	]) {
		const box = await control.boundingBox();
		expect(box && box.x >= 0 && box.x + box.width <= 390).toBe(true);
	}

	await page.goto(repoPath('/pulls'));
	expect(await page.getByRole('list', { name: 'Pull requests' }).ariaSnapshot()).toContain(
		`#${wide} wide into main`
	);
	await page.close();
});

test('alice’s open pull request page says when bob pushes to its branch', async () => {
	bobs.branch('moving');
	bobs.commit('moving.txt', 'one\n', 'Start moving');
	bobs.push('moving');
	const number = await openPull(bob, 'moving', 'Moving target');

	const page = await alice.context.newPage();
	await page.goto(repoPath(`/pulls/${number}`));
	await expect(page.getByRole('heading', { name: `Moving target #${number}` })).toBeVisible();
	bobs.commit('moving.txt', 'two\n', 'Keep moving');
	bobs.push('moving');

	const banner = page.getByRole('status').filter({ hasText: 'New commits were pushed.' });
	await expect(banner).toBeVisible({ timeout: 25_000 });
	await banner.getByRole('button', { name: 'Reload' }).click();
	await expect(banner).toHaveCount(0);
	await expect(tab(page, /^Commits/)).toContainText('2');
	await page.close();
});

test('a task ticked after the pull request was closed elsewhere stays unticked and says why', async () => {
	alices.branch('racing');
	alices.commit('racing.txt', 'go\n', 'Start racing');
	alices.push('racing');
	const number = await openPull(alice, 'racing', 'Racing ticks');
	const comment = await alice.context.request.post(apiPath(`/pulls/${number}/comments`), {
		headers: CSRF,
		data: { body: 'Please rename' }
	});
	expect(comment.status()).toBe(201);
	const { id } = (await comment.json()) as { id: number };
	const task = await alice.context.request.post(apiPath(`/pulls/${number}/comments/${id}/tasks`), {
		headers: CSRF,
		data: { body: 'Rename the file' }
	});
	expect(task.status()).toBe(201);

	const page = await alice.context.newPage();
	await page.goto(repoPath(`/pulls/${number}`));
	const box = page.getByRole('checkbox', { name: 'Rename the file' });
	await expect(box).toBeEnabled();
	const declined = await alice.context.request.post(apiPath(`/pulls/${number}/decline`), {
		headers: CSRF
	});
	expect(declined.status()).toBe(200);

	await box.check({ force: true });
	await expect(page.getByRole('alert')).toContainText('isn’t open any more');
	await expect(box).not.toBeChecked();
	await page.close();
});
