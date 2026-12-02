import { expect, test, type Page } from '@playwright/test';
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

const PNG = Buffer.from(
	'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==',
	'base64'
);

const README = `# Hello kibotos

![logo](img/logo.png)

Read [the source](src/).
`;

const MAIN_RS = `fn main() {
    println!("hello");
}
`;

const lastPush = (page: Page) =>
	page.getByRole('complementary').locator('dt:has-text("Last push") + dd');

test('push over HTTP with a token, then browse the tree, a highlighted file, raw text and an image', async ({
	page
}) => {
	const owner = await signUp(page.request);
	const name = unique('site');
	await createRepo(page.request, name);
	const token = await createToken(page, 'Read and write repositories');

	await page.goto(`/${owner}/${name}`);
	const clone = page.getByRole('group', { name: 'Clone' });
	await expect(clone.getByRole('button', { name: 'HTTP', exact: true })).toBeVisible();
	await expect(clone.getByRole('button', { name: 'HTTPS' })).toHaveCount(0);
	await expect(page.getByRole('heading', { name: 'Over HTTP', exact: true })).toBeVisible();
	await expect(lastPush(page)).toHaveText('Never');

	const box = sandbox();
	const url = new URL(`/${owner}/${name}.git`, ORIGIN);
	url.username = owner;
	url.password = token;
	box.ok(['clone', '--quiet', url.toString(), 'work']);
	box.ok(['symbolic-ref', 'HEAD', 'refs/heads/main'], box.dir('work'));
	box.write('work', 'README.md', README);
	box.write('work', 'src/main.rs', MAIN_RS);
	box.write('work', 'img/logo.png', PNG);
	box.commitAll('work', 'First commit');
	box.ok(['push', '--quiet', 'origin', 'main'], box.dir('work'));

	const tabs = page.getByRole('navigation', { name: 'Repository' });
	await tabs.getByRole('link', { name: /^Branches/ }).click();
	await expect(tabs.getByRole('link', { name: /^Branches/ })).toContainText('1');
	await expect(page.getByRole('link', { name: 'main', exact: true })).toBeVisible();
	await tabs.getByRole('link', { name: /^Overview/ }).click();
	await expect(lastPush(page)).toHaveText('just now');
	const readme = page.getByRole('region', { name: 'README.md' });
	await expect(readme.getByRole('heading', { name: 'Hello kibotos' })).toBeVisible();
	const logo = readme.getByRole('img', { name: 'logo' });
	await expect.poll(() => logo.evaluate((image: HTMLImageElement) => image.naturalWidth)).toBe(1);

	await readme.getByRole('link', { name: 'the source' }).click();
	await expect(page.getByRole('link', { name: 'main.rs' })).toBeVisible();

	await page
		.getByRole('navigation', { name: 'Repository' })
		.getByRole('link', { name: 'Files' })
		.click();
	await expect(page).toHaveURL(`/${owner}/${name}/tree/main`);
	await expect(
		page.getByRole('listitem').getByRole('link', { name: 'README.md', exact: true })
	).toBeVisible();
	await page.getByRole('link', { name: 'src/' }).click();
	await page.getByRole('link', { name: 'main.rs' }).click();
	await expect(page).toHaveURL(`/${owner}/${name}/tree/main/src/main.rs`);
	await expect(page.getByText('3 lines')).toBeVisible();
	await expect(page.locator('pre code span[class*="hl-"]').first()).toBeVisible();
	await page.locator('a[href="#L2"]').click();
	await expect(page).toHaveURL(/#L2$/);

	const raw = await page.getByRole('link', { name: 'Raw main.rs' }).getAttribute('href');
	const response = await page.request.get(raw ?? '');
	expect(response.status()).toBe(200);
	expect(response.headers()['content-type']).toBe('text/plain; charset=utf-8');
	expect(response.headers()['x-content-type-options']).toBe('nosniff');
	expect(await response.text()).toBe(MAIN_RS);

	await page
		.getByRole('navigation', { name: 'Path' })
		.getByRole('link', { name, exact: true })
		.click();
	await page.getByRole('link', { name: 'img/' }).click();
	await page.getByRole('link', { name: 'logo.png' }).click();
	const image = page.getByRole('img', { name: 'logo.png' });
	await expect
		.poll(() => image.evaluate((element: HTMLImageElement) => element.naturalWidth))
		.toBe(1);
});

test('push a branch with a slash over SSH and pick it in the ref picker', async ({ page }) => {
	const owner = await signUp(page.request);
	const name = unique('notes');
	await createRepo(page.request, name);
	const box = sandbox();

	await page.goto('/settings/keys');
	await page.getByLabel('Public key').fill(box.keygen('id_ed25519'));
	await page.getByRole('button', { name: 'Add key' }).click();
	await expect(page.getByText(/^SHA256:/)).toBeVisible();

	await page.goto(`/${owner}/${name}`);
	await expect(lastPush(page)).toHaveText('Never');
	const clone = page.getByRole('group', { name: 'Clone' });
	await clone.getByRole('button', { name: 'SSH' }).click();
	const sshUrl = await clone.getByLabel('Clone URL').inputValue();
	expect(sshUrl).toBe(`ssh://git@${SSH_BIND}/${owner}/${name}.git`);

	box.ok(['clone', '--quiet', sshUrl, 'work']);
	box.ok(['symbolic-ref', 'HEAD', 'refs/heads/main'], box.dir('work'));
	box.write('work', 'README.md', '# Notes\n');
	box.commitAll('work', 'Start notes');
	box.ok(['push', '--quiet', 'origin', 'main'], box.dir('work'));
	box.ok(['switch', '--quiet', '--create', 'feature/x'], box.dir('work'));
	box.write('work', 'docs/plan.md', '# Plan\n');
	box.commitAll('work', 'Add a plan');
	box.ok(['push', '--quiet', 'origin', 'feature/x'], box.dir('work'));

	await page.reload();
	await expect(lastPush(page)).toHaveText('just now');
	await page.getByRole('link', { name: 'Files' }).click();
	await expect(page.getByRole('link', { name: 'docs/' })).toHaveCount(0);
	await page.getByText('Branch', { exact: true }).click();
	await page
		.getByRole('navigation', { name: 'Branches and tags' })
		.getByRole('link', { name: 'feature/x' })
		.click();
	await expect(page).toHaveURL(`/${owner}/${name}/tree/feature%2Fx`);
	await page.getByRole('link', { name: 'docs/' }).click();
	await page.getByRole('link', { name: 'plan.md' }).click();
	await expect(page).toHaveURL(`/${owner}/${name}/tree/feature%2Fx/docs/plan.md`);
	await expect(page.locator('pre code')).toHaveText('# Plan');

	await page.reload();
	await expect(page.locator('pre code')).toHaveText('# Plan');
});

test('git refuses anonymous readers, read-only tokens and unknown keys until the repo is public', async ({
	page
}) => {
	const owner = await signUp(page.request);
	const name = unique('vault');
	await createRepo(page.request, name);
	const token = await createToken(page, 'Read repositories');
	const box = sandbox();
	const remote = `${ORIGIN}/${owner}/${name}.git`;

	const anonymous = box.git(['clone', '--quiet', remote, 'anonymous']);
	expect(anonymous.status).not.toBe(0);
	expect(anonymous.stderr).toContain('Authentication failed');

	const url = new URL(remote);
	url.username = owner;
	url.password = token;
	box.ok(['clone', '--quiet', url.toString(), 'reader']);
	box.ok(['symbolic-ref', 'HEAD', 'refs/heads/main'], box.dir('reader'));
	box.write('reader', 'README.md', '# Nope\n');
	box.commitAll('reader', 'Try to write');
	const push = box.git(['push', '--quiet', 'origin', 'main'], box.dir('reader'));
	expect(push.status).not.toBe(0);
	expect(push.stderr).toContain('403');

	box.keygen('id_stranger');
	const stranger = box.git(
		['clone', '--quiet', `ssh://git@${SSH_BIND}/${owner}/${name}.git`, 'stranger'],
		box.home,
		'id_stranger'
	);
	expect(stranger.status).not.toBe(0);
	expect(stranger.stderr).toContain('Permission denied (publickey)');

	const published = await page.request.patch(`/api/v1/repos/${owner}/${name}`, {
		headers: CSRF,
		data: { visibility: 'public' }
	});
	expect(published.status()).toBe(200);
	box.ok(['clone', '--quiet', remote, 'public']);
});

test('a read-only deploy key clones over SSH, can’t push and can’t also be a user key', async ({
	page
}) => {
	const owner = await signUp(page.request);
	const name = unique('deployed');
	await createRepo(page.request, name);
	const box = sandbox();
	const key = box.keygen('id_deploy');

	await page.goto(`/${owner}/${name}/settings/deploy-keys`);
	await page.getByLabel('Title').fill('build server');
	await page.getByLabel('Public key').fill(key);
	await page.getByRole('button', { name: 'Add deploy key' }).click();
	await expect(page.getByText('Read-only', { exact: true })).toBeVisible();

	const remote = `ssh://git@${SSH_BIND}/${owner}/${name}.git`;
	box.ok(['clone', '--quiet', remote, 'work'], box.home, 'id_deploy');
	box.ok(['symbolic-ref', 'HEAD', 'refs/heads/main'], box.dir('work'));
	box.write('work', 'README.md', '# Deployed\n');
	box.commitAll('work', 'Try to write');
	const push = box.git(['push', '--quiet', 'origin', 'main'], box.dir('work'), 'id_deploy');
	expect(push.status).not.toBe(0);
	expect(push.stderr).toContain('deploy key is read-only');

	const elsewhere = unique('elsewhere');
	await createRepo(page.request, elsewhere);
	const stray = box.git(
		['clone', '--quiet', `ssh://git@${SSH_BIND}/${owner}/${elsewhere}.git`, 'stray'],
		box.home,
		'id_deploy'
	);
	expect(stray.status).not.toBe(0);

	await page.goto('/settings/keys');
	await page.getByLabel('Public key').fill(key);
	await page.getByRole('button', { name: 'Add key' }).click();
	await expect(page.getByText('That key is already in use.')).toBeVisible();
});
