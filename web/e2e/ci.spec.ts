import { expect, test, type Browser, type BrowserContext, type Page } from '@playwright/test';
import {
	ADMIN,
	CSRF,
	ORIGIN,
	createRepo,
	createToken,
	sandbox,
	signIn,
	signUp,
	unique
} from './fixtures.ts';

test.describe.configure({ mode: 'serial', timeout: 120_000 });

type Person = { username: string; context: BrowserContext; page: Page };

type Summary = { id: number; status: string };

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

const config = (jobs: Record<string, { script: string[]; needs?: string[] }>) =>
	[
		'jobs:',
		...Object.entries(jobs).flatMap(([job, { script, needs }]) => [
			`  ${job}:`,
			'    image: alpine:3.22',
			...(needs ? [`    needs: [${needs.join(', ')}]`] : []),
			`    script: [${script.map((line) => JSON.stringify(line)).join(', ')}]`
		]),
		''
	].join('\n');

const work = (dir: string) => ({
	branch: (branch: string) => {
		box.ok(['fetch', '--quiet', 'origin'], box.dir(dir));
		box.ok(['switch', '--quiet', '--create', branch, 'origin/main'], box.dir(dir));
	},
	ci: (body: string, message: string) => {
		box.write(dir, '.kibotos-ci.yml', body);
		box.commitAll(dir, message);
	},
	push: (branch: string) => box.ok(['push', '--quiet', 'origin', branch], box.dir(dir))
});

const alices = work('alice');
const bobs = work('bob');

const latest = async (person: Person, ref: string) => {
	const response = await person.context.request.get(
		apiPath(`/pipelines?ref=${encodeURIComponent(ref)}`)
	);
	expect(response.status()).toBe(200);
	const [newest] = ((await response.json()) as { pipelines: Summary[] }).pipelines;
	expect(newest, `a pipeline on ${ref}`).toBeDefined();
	return newest;
};

const statusOf = (page: Page, heading: string) =>
	page.getByRole('heading', { level: 2, name: heading }).locator('xpath=following-sibling::*[1]');

const job = (page: Page, jobName: string) =>
	page
		.getByRole('list', { name: 'Jobs by stage' })
		.getByRole('listitem')
		.filter({
			has: page.getByRole('link', { name: jobName, exact: true }),
			hasNot: page.getByRole('list')
		});

test.beforeAll(async ({ browser }) => {
	[alice, bob, carol] = await Promise.all(
		['alice', 'bob', 'carol'].map((prefix) => join(browser, prefix))
	);
	name = unique('ci');
	await createRepo(alice.context.request, name);
	const added = await alice.context.request.put(apiPath(`/collaborators/${bob.username}`), {
		headers: CSRF,
		data: { role: 'developer' }
	});
	expect(added.ok()).toBe(true);
	box.ok([
		'clone',
		'--quiet',
		remote(alice, await createToken(alice.page, 'Read and write repositories')),
		'alice'
	]);
	box.ok(['symbolic-ref', 'HEAD', 'refs/heads/main'], box.dir('alice'));
});

test.afterAll(async () => {
	for (const person of [alice, bob, carol]) await person.context.close();
});

test('a push to main runs build then test, streams the build log and badges the commit', async () => {
	const { page } = alice;
	alices.ci(
		config({
			build: { script: ['echo start', 'sleep 3', 'echo end'] },
			test: { script: ['echo testing'], needs: ['build'] }
		}),
		'Add CI'
	);
	alices.push('main');
	const pipeline = await latest(alice, 'refs/heads/main');

	await page.goto(repoPath());
	await page
		.getByRole('navigation', { name: 'Repository' })
		.getByRole('link', { name: 'Pipelines' })
		.click();
	await expect(page.getByRole('link', { name: `Pipeline #${pipeline.id}` })).toBeVisible();
	await page.getByRole('link', { name: `Pipeline #${pipeline.id}` }).click();
	await expect(job(page, 'test')).toContainText('Needs build');
	await job(page, 'build').getByRole('link', { name: 'build', exact: true }).click();

	const log = page.getByRole('region', { name: 'Job output' });
	await expect(log).toContainText('start', { timeout: 30_000 });
	await expect(statusOf(page, 'build')).toHaveText('Running');
	await expect(log).toContainText('end', { timeout: 30_000 });
	await expect(statusOf(page, 'build')).toHaveText('Succeeded');

	await page.goto(repoPath(`/pipelines/${pipeline.id}`));
	await expect(statusOf(page, `Pipeline #${pipeline.id}`)).toHaveText('Succeeded', {
		timeout: 30_000
	});
	await expect(job(page, 'test')).toContainText('Succeeded');

	await page.goto(repoPath('/commits/main'));
	await expect(
		page.getByRole('link', { name: `Pipeline #${pipeline.id}: Succeeded` })
	).toBeVisible();
	await page.goto(repoPath('/branches'));
	await expect(
		page.getByRole('link', { name: `Pipeline #${pipeline.id}: Succeeded` })
	).toBeVisible();
});

test('a failing build fails the pipeline, skips test, and Retry starts a new pipeline', async () => {
	const { page } = alice;
	alices.ci(
		config({
			build: { script: ['echo broken', 'exit 1'] },
			test: { script: ['echo testing'], needs: ['build'] }
		}),
		'Break the build'
	);
	alices.push('main');
	const pipeline = await latest(alice, 'refs/heads/main');

	await page.goto(repoPath(`/pipelines/${pipeline.id}`));
	await expect(statusOf(page, `Pipeline #${pipeline.id}`)).toHaveText('Failed', {
		timeout: 30_000
	});
	await expect(job(page, 'build')).toContainText('Failed');
	await expect(job(page, 'test')).toContainText('Skipped');
	await job(page, 'build').getByRole('link', { name: 'build', exact: true }).click();
	await expect(page.getByRole('term').filter({ hasText: 'Exit code' })).toBeVisible();
	await expect(page.getByRole('definition').filter({ hasText: /^1$/ })).toBeVisible();

	await page.goto(repoPath('/commits/main'));
	await expect(page.getByRole('link', { name: `Pipeline #${pipeline.id}: Failed` })).toBeVisible();

	await page.goto(repoPath(`/pipelines/${pipeline.id}`));
	await page.getByRole('button', { name: 'Retry' }).click();
	await expect(page).not.toHaveURL(new RegExp(`/pipelines/${pipeline.id}$`));
	await expect(page.getByRole('heading', { level: 2, name: /^Pipeline #\d+$/ })).not.toHaveText(
		`Pipeline #${pipeline.id}`
	);
	await expect(page.getByText('Manual by')).toBeVisible();
});

test('with a passing pipeline required, a red PR cannot merge until its fix goes green', async () => {
	await alice.page.goto(repoPath('/settings'));
	await alice.page.getByRole('checkbox', { name: 'Require a passing pipeline' }).check();
	await alice.page.getByRole('button', { name: 'Save merge checks' }).click();
	await expect(alice.page.getByText('Merge checks saved.')).toBeVisible();

	alices.ci(config({ check: { script: ['echo ok'] } }), 'Fix the build');
	alices.push('main');

	box.ok([
		'clone',
		'--quiet',
		remote(bob, await createToken(bob.page, 'Read and write repositories')),
		'bob'
	]);
	bobs.branch('feature');
	bobs.ci(config({ check: { script: ['echo nope', 'exit 1'] } }), 'Try a feature');
	bobs.push('feature');
	const opened = await bob.context.request.post(apiPath('/pulls'), {
		headers: CSRF,
		data: { title: 'Feature', source: 'feature', target: 'main' }
	});
	expect(opened.status()).toBe(201);
	const { number } = (await opened.json()) as { number: number };
	const red = await latest(bob, 'refs/heads/feature');

	const { page } = alice;
	await page.goto(repoPath(`/pulls/${number}`));
	const checks = page.getByRole('list', { name: 'Merge checks' });
	await expect(checks.getByRole('link', { name: `Pipeline #${red.id} failed` })).toBeVisible({
		timeout: 30_000
	});
	await expect(page.getByRole('button', { name: 'Merge', exact: true })).toBeDisabled();

	bobs.ci(config({ check: { script: ['echo fixed'] } }), 'Fix the feature');
	bobs.push('feature');
	const green = await latest(bob, 'refs/heads/feature');
	expect(green.id).not.toBe(red.id);
	await page.reload();
	await expect(checks.getByRole('link', { name: `Pipeline #${green.id} succeeded` })).toBeVisible({
		timeout: 45_000
	});
	await page.getByRole('button', { name: 'Merge', exact: true }).click();
	await expect(page.getByRole('status').filter({ hasText: 'Merged' })).toBeVisible();
});

test('a config naming an unknown job fails the pipeline with the line, column and path', async () => {
	alices.branch('broken-config');
	alices.ci(
		config({ build: { script: ['true'] }, test: { script: ['true'], needs: ['biuld'] } }),
		'Misspell a need'
	);
	alices.push('broken-config');
	const pipeline = await latest(alice, 'refs/heads/broken-config');

	const { page } = alice;
	await page.goto(repoPath(`/pipelines/${pipeline.id}`));
	await expect(statusOf(page, `Pipeline #${pipeline.id}`)).toHaveText('Failed');
	const errors = page.getByRole('region', { name: 'Configuration error' });
	await expect(errors).toContainText(
		/line \d+, column \d+: jobs\.test\.needs\[0\]: unknown job "biuld"/
	);
	await expect(page.getByRole('list', { name: 'Jobs by stage' })).toHaveCount(0);
});

test('canceling a running job frees the runner for the next pipeline', async () => {
	alices.branch('slow');
	alices.ci(config({ wait: { script: ['sleep 300'] } }), 'Wait forever');
	alices.push('slow');
	const slow = await latest(alice, 'refs/heads/slow');

	const { page } = alice;
	await page.goto(repoPath(`/pipelines/${slow.id}`));
	await job(page, 'wait').getByRole('link', { name: 'wait', exact: true }).click();
	await expect(statusOf(page, 'wait')).toHaveText('Running', { timeout: 30_000 });
	await page.getByRole('button', { name: 'Cancel pipeline' }).click();
	await expect(statusOf(page, 'wait')).toHaveText('Canceled', { timeout: 10_000 });
	await page.goto(repoPath(`/pipelines/${slow.id}`));
	await expect(statusOf(page, `Pipeline #${slow.id}`)).toHaveText('Canceled');

	alices.ci(config({ quick: { script: ['echo done'] } }), 'Stop waiting');
	alices.push('slow');
	const next = await latest(alice, 'refs/heads/slow');
	expect(next.id).not.toBe(slow.id);
	await page.goto(repoPath(`/pipelines/${next.id}`));
	await expect(statusOf(page, `Pipeline #${next.id}`)).toHaveText('Succeeded', {
		timeout: 30_000
	});
});

test('Run pipeline keeps the picked branch while the list polls a running pipeline', async () => {
	alices.branch('busy');
	alices.ci(config({ wait: { script: ['sleep 8'] } }), 'Keep the runner busy');
	alices.push('busy');
	const busy = await latest(alice, 'refs/heads/busy');

	const { page } = alice;
	await page.goto(repoPath('/pipelines'));
	await expect(page.getByRole('link', { name: `Pipeline #${busy.id}` })).toBeVisible();
	const branch = page.getByLabel('Branch');
	await branch.selectOption('busy');
	const polled = (response: { url: () => string }) =>
		new URL(response.url()).pathname === apiPath('/pipelines');
	await page.waitForResponse(polled);
	await page.waitForResponse(polled);
	await expect(branch).toHaveValue('busy');

	await page.getByRole('button', { name: 'Run pipeline' }).click();
	await expect(page).toHaveURL(/\/pipelines\/\d+$/);
	const id = /\/pipelines\/(\d+)$/.exec(page.url())?.[1];
	const started = await alice.context.request.get(apiPath(`/pipelines/${id}`));
	expect(await started.json()).toMatchObject({ ref: 'refs/heads/busy', trigger: 'manual' });
});

test('a failed poll leaves a running pipeline, its list and its job log on screen', async () => {
	alices.branch('flaky');
	alices.ci(config({ pause: { script: ['echo waiting', 'sleep 8', 'echo resumed'] } }), 'Pause');
	alices.push('flaky');
	const flaky = await latest(alice, 'refs/heads/flaky');
	const { page } = alice;
	const failNextPoll = (path: string, status: number) =>
		new Promise<void>((served) => {
			let failed = false;
			void page.route(
				(url) => url.pathname === apiPath(path),
				async (route) => {
					if (failed) return route.fallback();
					failed = true;
					await route.fulfill({
						status,
						json: { error: { code: 'unavailable', message: 'restarting' } }
					});
					served();
				}
			);
		});
	const errorPage = page.getByRole('heading', { level: 1, name: /^50\d$/ });

	await page.goto(repoPath('/pipelines'));
	const link = page.getByRole('link', { name: `Pipeline #${flaky.id}` });
	await expect(link).toBeVisible();
	await failNextPoll('/pipelines', 502);
	await expect(link).toBeVisible();
	await expect(errorPage).toHaveCount(0);

	await link.click();
	await expect(statusOf(page, `Pipeline #${flaky.id}`)).toBeVisible();
	await job(page, 'pause').getByRole('link', { name: 'pause', exact: true }).click();
	const log = page.getByRole('region', { name: 'Job output' });
	await expect(log).toContainText('waiting', { timeout: 30_000 });
	await failNextPoll(`/pipelines/${flaky.id}`, 503);
	await expect(log).toBeVisible();
	await expect(log).toContainText('resumed', { timeout: 30_000 });
	await expect(statusOf(page, 'pause')).toHaveText('Succeeded', { timeout: 30_000 });
	await expect(errorPage).toHaveCount(0);
	await page.unrouteAll();
});

test('the site admin manages runners; others get 403 or a not-found page, outsiders 404', async ({
	browser
}) => {
	const context = await browser.newContext();
	await signIn(context.request, ADMIN.username, ADMIN.password);
	const page = await context.newPage();
	const runnerName = unique('build');

	await page.goto('/');
	await page.getByRole('banner').locator('summary').click();
	await page.getByRole('link', { name: 'Runners' }).click();
	await expect(page).toHaveURL(/\/admin\/runners$/);
	await page.getByLabel('Name').fill(runnerName);
	await page.getByRole('button', { name: 'Create runner' }).click();
	await expect(page.getByLabel('New runner token')).toHaveValue(/^kbr_[0-9A-Za-z]{43}$/);
	await page.reload();
	await expect(page.getByLabel('New runner token')).toHaveCount(0);
	const row = page.getByRole('listitem').filter({ hasText: runnerName });
	await expect(row).toContainText('never connected');
	await row.getByRole('button', { name: `Delete ${runnerName}` }).click();
	await row.getByRole('button', { name: `Delete ${runnerName}` }).click();
	await expect(page.getByRole('listitem').filter({ hasText: runnerName })).toHaveCount(0);
	await context.close();

	expect((await bob.context.request.get('/api/v1/admin/runners')).status()).toBe(403);
	await bob.page.goto('/admin/runners');
	await expect(bob.page.getByRole('heading', { name: '404' })).toBeVisible();

	const pipeline = await latest(alice, 'refs/heads/main');
	await carol.page.goto(repoPath('/pipelines'));
	await expect(carol.page.getByRole('heading', { name: '404' })).toBeVisible();
	expect((await carol.context.request.get(apiPath(`/pipelines/${pipeline.id}`))).status()).toBe(
		404
	);
	const [first] = (
		(await (await alice.context.request.get(apiPath(`/pipelines/${pipeline.id}`))).json()) as {
			jobs: { id: number }[];
		}
	).jobs;
	expect(first).toBeDefined();
	expect((await carol.context.request.get(apiPath(`/jobs/${first?.id}/log/stream`))).status()).toBe(
		404
	);
});
