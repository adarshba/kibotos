import { expect, test } from '@playwright/test';
import { ADMIN, CSRF, PASSWORD, accountMenu, signIn, signUp, unique } from './fixtures.ts';

test('sign up, see the empty dashboard, sign out and sign back in', async ({ page }) => {
	const username = unique('mira');
	await page.goto('/signup');
	await page.getByLabel('Username').fill(username);
	await page.getByLabel('Email').fill(`${username}@kibotos.test`);
	await page.getByLabel('Display name (optional)').fill('Mira Okafor');
	await page.getByLabel('Password').fill(PASSWORD);
	await page.getByRole('button', { name: 'Create account' }).click();

	await expect(page.getByRole('heading', { name: 'Your repositories' })).toBeVisible();
	await expect(page.getByText('You have no repositories yet.')).toBeVisible();
	await expect(accountMenu(page, username)).toBeVisible();

	await accountMenu(page, username).click();
	await page.getByRole('button', { name: 'Sign out' }).click();
	await expect(page.getByRole('banner').getByRole('link', { name: 'Sign in' })).toBeVisible();
	await expect(page.getByRole('heading', { name: 'Public repositories' })).toBeVisible();

	await page.getByRole('banner').getByRole('link', { name: 'Sign in' }).click();
	await page.getByLabel('Username or email').fill(`${username}@kibotos.test`);
	await page.getByLabel('Password').fill(PASSWORD);
	await page.getByRole('button', { name: 'Sign in' }).click();
	await expect(accountMenu(page, username)).toBeVisible();
	await expect(page.getByRole('heading', { name: 'Your repositories' })).toBeVisible();
});

test('the seeded admin signs in, and a user’s repeated wrong passwords hit the rate limit', async ({
	page
}) => {
	await page.goto('/login');
	await page.getByLabel('Username or email').fill(ADMIN.username);
	await page.getByLabel('Password').fill(ADMIN.password);
	await page.getByRole('button', { name: 'Sign in' }).click();
	await expect(accountMenu(page, ADMIN.username)).toBeVisible();

	await page.context().clearCookies();
	const locked = await signUp(page.context().request, unique('locked'));
	await page.context().clearCookies();
	await page.goto('/login');
	await page.getByLabel('Username or email').fill(locked);
	for (let attempt = 1; attempt <= 10; attempt++) {
		await page.getByLabel('Password').fill(`wrong-password-${attempt}`);
		await page.getByRole('button', { name: 'Sign in' }).click();
		await expect(page.getByRole('alert')).toHaveText('That username or password is wrong.');
	}
	await page.getByLabel('Password').fill('wrong-password-11');
	await page.getByRole('button', { name: 'Sign in' }).click();
	await expect(page.getByRole('alert')).toContainText('Too many attempts. Try again in');
});

test('sign out everywhere ends the session in every browser, mid-form and on reload', async ({
	browser
}) => {
	const first = await browser.newContext();
	const second = await browser.newContext();
	const username = await signUp(first.request);
	await signIn(second.request, username);

	const here = await first.newPage();
	const there = await second.newPage();
	await there.goto('/settings/profile');
	await expect(there.getByRole('heading', { name: 'Profile' })).toBeVisible();

	await here.goto('/settings/profile');
	await here.getByRole('button', { name: 'Sign out everywhere' }).click();
	await expect(here).toHaveURL(/\/login$/);

	await there.getByRole('button', { name: 'Save profile' }).click();
	await expect(there).toHaveURL(/\/login\?next=%2Fsettings%2Fprofile$/);
	await expect(there.getByRole('heading', { name: 'Sign in' })).toBeVisible();

	await there.goto('/settings/tokens');
	await there.reload();
	await expect(there).toHaveURL(/\/login\?next=%2Fsettings%2Ftokens$/);

	await first.close();
	await second.close();
});

test('a session ended elsewhere returns the user to the page they clicked', async ({ page }) => {
	const username = await signUp(page.request);
	await page.goto('/settings/profile');
	await expect(page.getByRole('heading', { name: 'Profile' })).toBeVisible();
	const ended = await page.request.delete('/api/v1/user/sessions', { headers: CSRF });
	expect(ended.status()).toBe(204);

	const tokens = page.getByRole('link', { name: 'Access tokens' });
	const preloaded = page.waitForResponse('**/api/v1/user/tokens');
	await tokens.hover();
	expect((await preloaded).status()).toBe(401);
	await tokens.click();
	await expect(page).toHaveURL(/\/login\?next=%2Fsettings%2Ftokens$/);
	await expect(page.getByRole('heading', { name: 'Sign in' })).toBeVisible();
	await page.getByLabel('Username or email').fill(username);
	await page.getByLabel('Password').fill(PASSWORD);
	await page.getByRole('button', { name: 'Sign in' }).click();
	await expect(page).toHaveURL(/\/settings\/tokens$/);
});
