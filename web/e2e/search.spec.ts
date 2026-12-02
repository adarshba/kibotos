import { expect, test, type Page } from '@playwright/test';
import { CSRF, createRepo, signUp, unique } from './fixtures.ts';

const issuesTab = (page: Page) =>
	page.getByRole('navigation', { name: 'Result types' }).getByRole('link', { name: /^Issues/ });

test('search shows and counts only issues the viewer can read', async ({ page, browser }) => {
	const alice = await signUp(page.request);
	const shared = unique('open');
	const hidden = unique('hidden');
	await createRepo(page.request, shared, 'public');
	await createRepo(page.request, hidden, 'private');
	const word = `zebra${unique('w').replace(/[^a-z0-9]/g, '')}`;
	for (const [repo, title] of [
		[shared, `${word} in the open`],
		[hidden, `${word} behind the door`]
	] as const) {
		const opened = await page.request.post(`/api/v1/repos/${alice}/${repo}/issues`, {
			headers: CSRF,
			data: { title }
		});
		expect(opened.status()).toBe(201);
	}

	const carolContext = await browser.newContext();
	const carol = await carolContext.newPage();
	await signUp(carol.request, unique('carol'));
	await carol.goto(`/search?q=${word}&type=issues`);
	await expect(carol.getByRole('link', { name: `${word} in the open` })).toBeVisible();
	await expect(issuesTab(carol)).toContainText('1');
	await expect(carol.getByText(`${word} behind the door`)).toHaveCount(0);
	await carolContext.close();

	await page.goto('/');
	await page.getByRole('searchbox', { name: 'Search' }).fill(word);
	await page.getByRole('searchbox', { name: 'Search' }).press('Enter');
	await expect(page).toHaveURL(`/search?q=${word}`);
	await issuesTab(page).click();
	await expect(page.getByRole('link', { name: `${word} in the open` })).toBeVisible();
	await expect(page.getByRole('link', { name: `${word} behind the door` })).toBeVisible();
	await expect(issuesTab(page)).toContainText('2');
});

test('a repository filter that names no readable repo keeps the search form', async ({ page }) => {
	const missing = `nobody/${unique('gone')}`;
	await page.goto(`/search?q=zebra&type=issues&repo=${missing}`);
	await expect(page.getByRole('alert')).toHaveText(
		`There is no repository ${missing} you can read.`
	);
	await expect(page.getByRole('searchbox', { name: 'Search for' })).toHaveValue('zebra');
	await expect(page.getByRole('textbox', { name: 'In repository' })).toHaveValue(missing);
});
