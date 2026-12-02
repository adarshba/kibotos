import {
	expect,
	test,
	type APIRequestContext,
	type BrowserContext,
	type Page
} from '@playwright/test';
import { CSRF, ORIGIN, createRepo, createToken, sandbox, signUp, unique } from './fixtures.ts';

const PNG = Buffer.from(
	'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==',
	'base64'
);

const LIB_RS = `pub fn greet() -> &'static str {
    "hello"
}

pub fn part() -> u8 {
    1
}
`;

const NOTES = 55;

const LONG_AUTHOR = 'Averyveryverylongunbrokenauthornamethatkeepsgoingpastthephonewidth';

test.describe.configure({ mode: 'serial', timeout: 60_000 });

let owner = '';
let name = '';
let context: BrowserContext;
let request: APIRequestContext;

test.beforeAll(async ({ browser }) => {
	context = await browser.newContext();
	request = context.request;
	owner = await signUp(request);
	name = unique('history');
	await createRepo(request, name, 'public');
	const token = await createToken(await context.newPage(), 'Read and write repositories');

	const box = sandbox();
	const url = new URL(`/${owner}/${name}.git`, ORIGIN);
	url.username = owner;
	url.password = token;
	box.ok(['clone', '--quiet', url.toString(), 'work']);
	const work = box.dir('work');
	box.ok(['symbolic-ref', 'HEAD', 'refs/heads/main'], work);

	box.write('work', 'README.md', '# History\n');
	box.write('work', 'src/lib.rs', LIB_RS);
	box.write('work', 'img/logo.png', PNG);
	box.write('work', 'docs/old.md', 'one\ntwo\nthree\n');
	box.commitAll('work', 'Start the project');
	box.ok(['tag', 'v0.1'], work);

	box.write('work', 'img/logo.png', Buffer.concat([PNG, Buffer.from([0, 1, 2])]));
	box.commitAll('work', 'Redraw the logo');
	box.ok(['branch', 'stale'], work);

	box.ok(['mv', 'src/lib.rs', 'src/core.rs'], work);
	box.write('work', 'src/core.rs', LIB_RS.replace('"hello"', '"hello, core"'));
	box.commitAll('work', 'Rename lib to core');

	box.ok(['rm', '--quiet', 'docs/old.md'], work);
	box.commitAll('work', 'Drop the old docs');

	for (let note = 1; note <= NOTES; note++) {
		box.write('work', 'notes.txt', `note ${note}\n`);
		box.commitAll('work', `Note ${note}`);
	}

	box.ok(['switch', '--quiet', '--create', 'feature'], work);
	box.write('work', 'src/feature.rs', 'pub fn feature() {}\n');
	box.write('work', 'src/core.rs', `${LIB_RS}\npub mod feature;\n`);
	box.commitAll('work', 'Add the feature');
	box.ok(['switch', '--quiet', 'main'], work);
	box.ok(['merge', '--quiet', '--no-ff', 'feature', '--message', "Merge branch 'feature'"], work);
	box.ok(['tag', '--annotate', 'v1.0', '--message', 'First release'], work);

	box.ok(['switch', '--quiet', '--create', 'wip'], work);
	box.write('work', 'wip.txt', 'one\n');
	box.commitAll('work', 'WIP one');
	box.write('work', 'wip.txt', 'two\n');
	box.ok(['add', '--all'], work);
	box.ok(
		['commit', '--quiet', '--author', `${LONG_AUTHOR} <long@kibotos.test>`, '--message', 'WIP two'],
		work
	);
	box.ok(['push', '--quiet', 'origin', 'main', 'feature', 'wip', 'stale', 'v0.1', 'v1.0'], work);
});

test.afterAll(async () => {
	await context.close();
});

const repoPath = (path = '') => `/${owner}/${name}${path}`;

const commitRows = (page: Page) =>
	page.getByRole('region', { name: /^Commits on / }).getByRole('listitem');

const subjects = (page: Page) => commitRows(page).locator('a[href*="/commit/"]:not([aria-hidden])');

test('the log pages through every commit on main, merges included', async ({ page }) => {
	await page.goto(repoPath());
	await page
		.getByRole('navigation', { name: 'Repository' })
		.getByRole('link', { name: 'Commits' })
		.click();
	await expect(page).toHaveURL(repoPath('/commits/main'));
	await expect(page.getByRole('heading', { name: /^Commits on / }).first()).toBeVisible();
	await expect(commitRows(page)).toHaveCount(50);
	await expect(page.getByRole('link', { name: 'Newer' })).toHaveCount(0);

	await page.getByRole('link', { name: 'Older' }).click();
	await expect(page).toHaveURL(repoPath('/commits/main?page=2'));
	await expect(commitRows(page)).toHaveCount(61 - 50);
	await expect(subjects(page).last()).toHaveText('Start the project');
	await expect(page.getByRole('link', { name: 'Older' })).toHaveCount(0);

	await page.getByRole('link', { name: 'Newer' }).click();
	await expect(page).toHaveURL(repoPath('/commits/main'));
	await expect(commitRows(page)).toHaveCount(50);

	await page.getByRole('link', { name: "Merge branch 'feature'" }).click();
	await expect(page.getByRole('heading', { name: "Merge branch 'feature'" })).toBeVisible();
	const parents = page.locator('dt:has-text("Parents") + dd').getByRole('link');
	await expect(parents).toHaveCount(2);
	await parents.nth(1).click();
	await expect(page.getByRole('heading', { name: 'Add the feature' })).toBeVisible();
});

test('history of a file starts at its rename, and a folder’s history shows its deletion', async ({
	page
}) => {
	await page.goto(repoPath('/tree/main/src/core.rs'));
	await page.getByRole('link', { name: 'History of src/core.rs' }).click();
	await expect(page).toHaveURL(repoPath('/commits/main/src/core.rs'));
	await expect(subjects(page)).toHaveText(['Add the feature', 'Rename lib to core']);

	await page.goto(repoPath('/tree/stale/docs'));
	await page.getByRole('link', { name: 'History of docs' }).click();
	await expect(page).toHaveURL(repoPath('/commits/stale/docs'));
	await expect(subjects(page)).toHaveText(['Start the project']);
	await expect(page.getByRole('link', { name: 'Browse files at stale' })).toHaveAttribute(
		'href',
		repoPath('/tree/stale/docs')
	);

	await page.getByText('Branch', { exact: true }).click();
	await page
		.getByRole('navigation', { name: 'Branches and tags' })
		.getByRole('link', { name: 'main' })
		.click();
	await expect(page).toHaveURL(repoPath('/commits/main/docs'));
	await expect(subjects(page)).toHaveText(['Drop the old docs', 'Start the project']);
	await expect(page.getByRole('link', { name: 'Browse files at main' })).toHaveCount(0);
});

const openCommit = async (page: Page, path: string, subject: string) => {
	await page.goto(repoPath(`/commits/main/${path}`));
	await page.getByRole('link', { name: subject, exact: true }).click();
	await expect(page.getByRole('heading', { name: subject })).toBeVisible();
};

test('a commit shows renames, deletions, binary changes and merges, with summary anchors', async ({
	page
}) => {
	await openCommit(page, 'src/core.rs', 'Rename lib to core');
	const rename = page.getByRole('region', { name: 'src/lib.rs → src/core.rs' });
	await expect(rename.getByText('renamed', { exact: true })).toBeVisible();
	await expect(rename.getByText('+1', { exact: true })).toBeVisible();
	await expect(rename.getByText('−1', { exact: true })).toBeVisible();
	await expect(rename.getByRole('row').filter({ hasText: '"hello, core"' })).toHaveCount(1);

	await openCommit(page, 'docs', 'Drop the old docs');
	const deletion = page.getByRole('region', { name: 'docs/old.md' });
	await expect(deletion.getByText('deleted', { exact: true })).toBeVisible();
	await expect(deletion.getByText('−3', { exact: true })).toBeVisible();
	await expect(deletion.getByRole('row')).toHaveText([
		/^@@ -1,3 \+0,0 @@$/,
		/^1\s*−\s*one$/,
		/^2\s*−\s*two$/,
		/^3\s*−\s*three$/
	]);

	await openCommit(page, 'img/logo.png', 'Redraw the logo');
	await expect(
		page.getByRole('region', { name: 'img/logo.png' }).getByText('Binary file')
	).toBeVisible();

	await page.goto(repoPath('/commits/main'));
	await page.getByRole('link', { name: "Merge branch 'feature'" }).click();
	await expect(page.getByRole('region', { name: 'src/feature.rs' })).toBeVisible();
	await page.getByRole('link', { name: 'src/core.rs', exact: true }).click();
	await expect(page).toHaveURL(/#file-src%2Fcore\.rs$/);
	await expect(page.getByRole('region', { name: 'src/core.rs', exact: true })).toBeInViewport();
});

test('a long author name wraps instead of widening the log on a phone', async ({ page }) => {
	await page.setViewportSize({ width: 375, height: 800 });
	await page.goto(repoPath('/commits/wip'));
	await expect(commitRows(page).first()).toContainText(LONG_AUTHOR);
	expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(375);
});

test('diff text keeps 4.5:1 contrast on added and removed rows in both schemes', async ({
	browser
}) => {
	for (const colorScheme of ['light', 'dark'] as const) {
		const context = await browser.newContext({ colorScheme });
		const page = await context.newPage();
		await openCommit(page, 'src/core.rs', 'Rename lib to core');
		const ratios = await page.evaluate(() => {
			const context = document.createElement('canvas').getContext('2d', {
				willReadFrequently: true
			});
			if (!context) throw new Error('no canvas');
			const paint = (colors: string[]) => {
				for (const color of colors) {
					context.fillStyle = color;
					context.fillRect(0, 0, 1, 1);
				}
				return [...context.getImageData(0, 0, 1, 1).data.slice(0, 3)];
			};
			const luminance = (rgb: number[]) => {
				const [r = 0, g = 0, b = 0] = rgb.map((value) => {
					const c = value / 255;
					return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
				});
				return 0.2126 * r + 0.7152 * g + 0.0722 * b;
			};
			const layers = (element: Element | null): string[] =>
				element
					? [...layers(element.parentElement), getComputedStyle(element).backgroundColor]
					: ['#ffffff'];
			return [...document.querySelectorAll('tr[class] td, tr[class] td span')]
				.filter((element) =>
					[...element.childNodes].some(
						(node) => node.nodeType === Node.TEXT_NODE && node.textContent?.trim()
					)
				)
				.map((element) => {
					const [x, y] = [
						luminance(paint([getComputedStyle(element).color])),
						luminance(paint(layers(element)))
					].sort((a, b) => b - a);
					return { text: element.textContent?.trim(), ratio: (x + 0.05) / (y + 0.05) };
				});
		});
		expect(ratios.length, colorScheme).toBeGreaterThan(4);
		for (const { text, ratio } of ratios)
			expect(ratio, `${colorScheme} ${text}`).toBeGreaterThanOrEqual(4.5);
		await context.close();
	}
});

test('branches show the default first and how far each is ahead or behind', async ({ page }) => {
	await page.goto(repoPath());
	await page.getByRole('link', { name: 'Branches 4' }).click();
	await expect(page).toHaveURL(repoPath('/branches'));
	const rows = page.getByRole('list', { name: 'Branches' }).getByRole('listitem');
	const row = (branch: string) =>
		rows.filter({ has: page.getByRole('link', { name: branch, exact: true }) });
	await expect(rows).toHaveCount(4);
	await expect(rows.first().getByRole('link', { name: 'main', exact: true })).toBeVisible();
	await expect(rows.first()).toContainText('Default');
	await expect(rows.first()).not.toContainText('ahead');
	await expect(row('wip')).toContainText('2 ahead');
	await expect(row('wip')).toContainText('0 behind');
	await expect(row('stale')).toContainText('59 behind');
	await expect(row('feature')).toContainText('1 behind');
});

test('tags show annotations and taggers only for annotated tags', async ({ page }) => {
	await page.goto(repoPath());
	await page.getByRole('link', { name: 'Tags 2' }).click();
	await expect(page).toHaveURL(repoPath('/tags'));
	const rows = page.getByRole('list', { name: 'Tags' }).getByRole('listitem');
	const row = (tag: string) =>
		rows.filter({ has: page.getByRole('link', { name: tag, exact: true }) });
	await expect(rows).toHaveCount(2);
	const annotated = row('v1.0');
	await expect(annotated).toContainText('First release');
	await expect(annotated).toContainText('Tagged by E2E');
	const lightweight = row('v0.1');
	await expect(lightweight).toContainText('Start the project');
	await expect(lightweight).not.toContainText('Tagged by');
});

test('an empty repo shows empty states, and a private repo’s commits are hidden from strangers', async ({
	page,
	browser
}) => {
	const empty = unique('blank');
	await createRepo(request, empty, 'public');
	for (const [tab, text] of [
		['Commits', 'There are no commits yet.'],
		['Branches 0', 'There are no branches yet.'],
		['Tags 0', 'There are no tags yet.']
	] as const) {
		await page.goto(`/${owner}/${empty}`);
		await page
			.getByRole('navigation', { name: 'Repository' })
			.getByRole('link', { name: tab })
			.click();
		await expect(page.getByText(text)).toBeVisible();
	}

	await page.goto(repoPath('/commits/main/README.md'));
	await page.getByRole('link', { name: 'Start the project', exact: true }).click();
	const commitPath = new URL(page.url()).pathname;
	const sha = commitPath.split('/').at(-1) ?? '';

	const hidden = await request.patch(`/api/v1/repos/${owner}/${name}`, {
		headers: CSRF,
		data: { visibility: 'private' }
	});
	expect(hidden.status()).toBe(200);

	const anonymous = await browser.newContext();
	const visitor = await anonymous.newPage();
	await visitor.goto(commitPath);
	await expect(visitor.getByRole('heading', { name: '404' })).toBeVisible();
	const api = await anonymous.request.get(`/api/v1/repos/${owner}/${name}/commits/${sha}`);
	expect(api.status()).toBe(404);
	await anonymous.close();
});
