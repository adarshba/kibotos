import { expect, test } from '@playwright/test';
import { ORIGIN, SSH_BIND, createRepo, signUp, unique } from './fixtures.ts';

test('create a private repo, see it, list it, then publish it for anonymous readers', async ({
	page,
	browser
}) => {
	const owner = await signUp(page.request);
	const name = unique('tools');

	await page.goto('/new');
	await page.getByLabel('Name').fill(name);
	await page.getByLabel('Description (optional)').fill('Scripts we share');
	await page.getByRole('button', { name: 'Create repository' }).click();

	await expect(page).toHaveURL(`/${owner}/${name}`);
	await expect(page.getByRole('heading', { name: 'This repository is empty' })).toBeVisible();
	await expect(
		page.getByText(`git clone http://127.0.0.1:38110/${owner}/${name}.git`)
	).toBeVisible();
	await expect(
		page.getByText(`git clone ssh://git@${SSH_BIND}/${owner}/${name}.git`)
	).toBeVisible();
	await expect(page.getByText('git push -u origin main').first()).toBeVisible();
	await expect(page.getByText('Private', { exact: true })).toBeVisible();

	await page.goto('/');
	await expect(page.getByRole('link', { name: `${owner}/${name}` })).toBeVisible();

	await page.getByRole('link', { name: `${owner}/${name}` }).click();
	await page.getByRole('link', { name: 'Settings' }).click();
	await page.getByLabel('Description').fill('Scripts the whole team shares');
	await page.getByLabel('Public').check();
	await page.getByRole('button', { name: 'Save changes' }).click();
	await expect(page.getByRole('status').filter({ hasText: 'Changes saved.' })).toBeVisible();

	const anonymous = await browser.newContext();
	const visitor = await anonymous.newPage();
	await visitor.goto(`/${owner}/${name}`);
	await expect(visitor.getByText('Scripts the whole team shares')).toBeVisible();
	await expect(visitor.getByRole('link', { name: 'Settings' })).toHaveCount(0);
	await visitor.goto('/explore');
	await expect(visitor.getByRole('link', { name: `${owner}/${name}` })).toBeVisible();
	await anonymous.close();
});

test('an outsider gets the same 404 for a private repo as for a missing one', async ({
	page,
	browser
}) => {
	const owner = await signUp(page.request);
	const name = unique('secret');
	await createRepo(page.request, name);

	const anonymous = await browser.newContext();
	const visitor = await anonymous.newPage();
	for (const repo of [name, unique('missing')]) {
		await visitor.goto(`/${owner}/${repo}`);
		await expect(visitor.getByRole('heading', { name: '404' })).toBeVisible();
		await expect(
			visitor.getByText(`There is no repository called ${owner}/${repo}.`)
		).toBeVisible();
	}
	await anonymous.close();
});

test('delete a repo by typing its name, then create the same name again', async ({ page }) => {
	const owner = await signUp(page.request);
	const name = unique('scratch');
	await createRepo(page.request, name);

	await page.goto(`/${owner}/${name}/settings`);
	const remove = page.getByRole('button', { name: 'Delete this repository' });
	await expect(remove).toBeDisabled();
	await page.getByLabel(`Type ${name} to confirm`).fill(name);
	await remove.click();

	await expect(page).toHaveURL('/');
	await expect(page.getByText('You have no repositories yet.')).toBeVisible();

	await page.goto('/new');
	await page.getByLabel('Name').fill(name);
	await page.getByRole('button', { name: 'Create repository' }).click();
	await expect(page).toHaveURL(`/${owner}/${name}`);
	await expect(page.getByRole('heading', { name: 'This repository is empty' })).toBeVisible();
});

test('creating a name that is already taken explains the conflict', async ({ page }) => {
	await signUp(page.request);
	const name = unique('twice');
	await createRepo(page.request, name);

	await page.goto('/new');
	await page.getByLabel('Name').fill(name);
	await page.getByRole('button', { name: 'Create repository' }).focus();
	await page.keyboard.press('Enter');
	await expect(page.getByText('You already have a repository with that name.')).toBeVisible();
	await expect(page.getByLabel('Name')).toHaveAttribute('aria-invalid', 'true');
	await expect(page.getByLabel('Name')).toBeFocused();
});

test('the API page documents create_repo and its body schema without leaving the origin', async ({
	page
}) => {
	const outside: string[] = [];
	page.on('request', (request) => {
		if (!request.url().startsWith(ORIGIN)) outside.push(request.url());
	});

	await page.goto('/');
	await page.getByRole('contentinfo').getByRole('link', { name: 'API' }).click();
	await expect(page).toHaveURL('/help/api');
	const operation = page.getByRole('listitem').filter({ hasText: 'create_repo' });
	await operation.locator('summary').click();
	await expect(operation.getByText('application/json', { exact: true })).toBeVisible();
	await operation.getByRole('link', { name: 'RepoRequest' }).first().click();
	const schema = page.locator('#schema-RepoRequest');
	await expect(schema).toHaveAttribute('open', '');
	await expect(schema.getByRole('cell', { name: 'visibility', exact: true })).toBeVisible();
	expect(outside).toEqual([]);
});
