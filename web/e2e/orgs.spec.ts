import { expect, test } from '@playwright/test';
import { ORIGIN, createToken, sandbox, signUp, unique } from './fixtures.ts';

test('a team grant lets a non-member push to a private org repo until it is removed', async ({
	page,
	browser
}) => {
	await signUp(page.request);
	const bobContext = await browser.newContext();
	const bobPage = await bobContext.newPage();
	const bob = await signUp(bobPage.request, unique('bob'));
	const org = unique('acme');

	await page.goto('/orgs/new');
	await page.getByLabel('Name', { exact: true }).fill(org);
	await page.getByRole('button', { name: 'Create organization' }).click();
	await expect(page).toHaveURL(`/${org}`);
	await expect(page.getByRole('heading', { name: org })).toBeVisible();

	await page.getByRole('main').getByRole('link', { name: 'New repository' }).click();
	await expect(page.getByLabel('Owner')).toHaveValue(org);
	await page.getByLabel('Name').fill('app');
	await page.getByRole('button', { name: 'Create repository' }).click();
	await expect(page).toHaveURL(`/${org}/app`);
	await expect(page.getByText('Private', { exact: true })).toBeVisible();

	await page.goto(`/orgs/${org}/teams`);
	await page.getByLabel('Team name').fill('devs');
	await page.getByRole('button', { name: 'Create team' }).click();
	await expect(page).toHaveURL(`/orgs/${org}/teams/devs`);
	await page.getByLabel('Add a member').fill(bob);
	await page.getByRole('button', { name: 'Add member' }).click();
	await expect(page.getByRole('link', { name: bob })).toBeVisible();
	await page.getByLabel('Repository', { exact: true }).fill('app');
	await page.getByLabel('Role', { exact: true }).selectOption('developer');
	await page.getByRole('button', { name: 'Add repository' }).click();
	const grant = page.getByRole('listitem').filter({ hasText: `${org}/app` });
	await expect(grant.getByRole('combobox', { name: 'Role on app' })).toHaveValue('developer');

	await page.goto(`/${org}/app/settings`);
	await expect(page.getByText('This repository has no collaborators.')).toBeVisible();
	await expect(page.getByRole('button', { name: `Remove ${bob}` })).toHaveCount(0);
	await page.goto(`/orgs/${org}/teams/devs`);

	const box = sandbox();
	const url = new URL(`/${org}/app.git`, ORIGIN);
	url.username = bob;
	url.password = await createToken(bobPage, 'Read and write repositories');
	box.ok(['clone', '--quiet', url.toString(), 'work']);
	box.ok(['symbolic-ref', 'HEAD', 'refs/heads/main'], box.dir('work'));
	box.write('work', 'README.md', '# app\n');
	box.commitAll('work', 'First commit');
	box.ok(['push', '--quiet', 'origin', 'main'], box.dir('work'));
	await bobPage.goto(`/${org}/app`);
	await expect(
		bobPage.getByRole('region', { name: 'README.md' }).getByRole('heading', { name: 'app' })
	).toBeVisible();

	await grant.getByRole('button', { name: 'Remove app' }).click();
	await grant.getByRole('button', { name: 'Remove app' }).click();
	await expect(page.getByText('This team has no repositories.')).toBeVisible();

	box.write('work', 'README.md', '# app\n\nAgain.\n');
	box.commitAll('work', 'Second commit');
	expect(box.git(['push', '--quiet', 'origin', 'main'], box.dir('work')).status).not.toBe(0);
	await bobPage.goto(`/${org}/app`);
	await expect(bobPage.getByRole('heading', { name: '404' })).toBeVisible();
	await bobContext.close();
});

test('an org lists its members publicly and refuses to lose its last owner', async ({
	page,
	browser
}) => {
	const alice = await signUp(page.request);
	const org = unique('guild');
	await page.goto('/orgs/new');
	await page.getByLabel('Name', { exact: true }).fill(org);
	await page.getByRole('button', { name: 'Create organization' }).click();
	await expect(page).toHaveURL(`/${org}`);

	await page
		.getByRole('navigation', { name: 'Organization' })
		.getByRole('link', { name: 'Members' })
		.click();
	await page.getByLabel(`Role of ${alice}`).selectOption('developer');
	await expect(
		page.getByText('An organization needs at least one owner. Make someone else an owner first.')
	).toBeVisible();

	const anonymous = await browser.newContext();
	const visitor = await anonymous.newPage();
	await visitor.goto(`/orgs/${org}/members`);
	await expect(visitor.getByRole('link', { name: alice })).toBeVisible();
	await expect(
		visitor
			.getByRole('navigation', { name: 'Organization' })
			.getByRole('link', { name: 'Settings' })
	).toHaveCount(0);
	await anonymous.close();
});
