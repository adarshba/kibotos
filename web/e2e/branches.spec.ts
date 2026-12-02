import { expect, test } from '@playwright/test';
import {
	CSRF,
	ORIGIN,
	RECEIVER,
	createRepo,
	createToken,
	received,
	sandbox,
	signUp,
	unique
} from './fixtures.ts';

type Push = { ref: string; before: string | null; after: string | null };

test('a developer deletes a branch from the branches page, declining its pull request and firing a push hook', async ({
	page,
	browser
}) => {
	const owner = await signUp(page.request);
	const name = unique('pruned');
	await createRepo(page.request, name);
	const api = `/api/v1/repos/${owner}/${name}`;
	const path = `/hooks/${unique('delete')}`;
	const hooked = await page.request.post(`${api}/hooks`, {
		headers: CSRF,
		data: { url: `${RECEIVER}${path}`, events: ['push'] }
	});
	expect(hooked.status()).toBe(201);
	const restricted = await page.request.post(`${api}/branch-permissions`, {
		headers: CSRF,
		data: { matcher: { kind: 'pattern', value: 'release/*' }, kind: 'no_deletes' }
	});
	expect(restricted.status()).toBe(201);

	const box = sandbox();
	const url = new URL(`/${owner}/${name}.git`, ORIGIN);
	url.username = owner;
	url.password = await createToken(page, 'Read and write repositories');
	box.ok(['clone', '--quiet', url.toString(), 'work']);
	const work = box.dir('work');
	box.ok(['symbolic-ref', 'HEAD', 'refs/heads/main'], work);
	box.write('work', 'README.md', '# Pruned\n');
	box.commitAll('work', 'Start');
	box.ok(['branch', 'release/1'], work);
	box.ok(['switch', '--quiet', '--create', 'feature'], work);
	box.write('work', 'feature.txt', 'feature\n');
	box.commitAll('work', 'Add the feature');
	box.ok(['push', '--quiet', 'origin', 'main', 'release/1', 'feature'], work);
	const tip = box.ok(['rev-parse', 'feature'], work).stdout.trim();

	const opened = await page.request.post(`${api}/pulls`, {
		headers: CSRF,
		data: { title: 'A feature', source: 'feature', target: 'main' }
	});
	expect(opened.status()).toBe(201);
	const { number } = (await opened.json()) as { number: number };

	const context = await browser.newContext();
	const bob = await signUp(context.request, unique('bob'));
	const added = await page.request.put(`${api}/collaborators/${bob}`, {
		headers: CSRF,
		data: { role: 'developer' }
	});
	expect(added.ok()).toBe(true);
	const bobs = await context.newPage();

	await bobs.goto(`/${owner}/${name}/branches`);
	const rows = bobs.getByRole('list', { name: 'Branches' }).getByRole('listitem');
	const row = (branch: string) =>
		rows.filter({ has: bobs.getByRole('link', { name: branch, exact: true }) });
	await expect(rows).toHaveCount(3);
	await expect(row('main').getByRole('button', { name: /^Delete/ })).toHaveCount(0);
	await expect(row('release/1').getByRole('button', { name: /^Delete/ })).toHaveCount(0);

	await row('feature').getByRole('button', { name: 'Delete feature' }).click();
	await row('feature').getByRole('button', { name: 'Cancel' }).click();
	await row('feature').getByRole('button', { name: 'Delete feature' }).click();
	await expect(row('feature').getByRole('button', { name: 'Delete feature' })).toBeFocused();
	await row('feature').getByRole('button', { name: 'Delete feature' }).press('Enter');
	await expect(rows).toHaveCount(2);
	await expect(bobs.getByRole('link', { name: 'feature', exact: true })).toHaveCount(0);
	await expect(
		bobs.getByRole('navigation', { name: 'Repository' }).getByRole('link', { name: 'Branches 2' })
	).toBeVisible();

	await bobs.goto(`/${owner}/${name}/pulls/${number}`);
	await expect(bobs.getByRole('list', { name: 'Activity' })).toContainText(`${bob} declined this`);
	const header = bobs.getByRole('main').locator('header', { hasText: 'wanted to merge' });
	await expect(header).toContainText('wanted to merge feature into main');
	await expect(header.getByRole('link', { name: 'feature', exact: true })).toHaveCount(0);
	await expect(header.getByRole('link', { name: 'main', exact: true })).toBeVisible();

	const deletion = async () =>
		(await received(path))
			.map((hit) => JSON.parse(hit.body) as Push)
			.find((push) => push.ref === 'refs/heads/feature' && push.after === null);
	await expect
		.poll(deletion, { timeout: 15_000 })
		.toEqual(expect.objectContaining({ before: tip, after: null }));
	await context.close();
});
