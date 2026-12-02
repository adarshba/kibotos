import { expect, test } from '@playwright/test';
import { signUp, unique } from './fixtures.ts';

const ED25519 =
	'ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAINRfK2t7KvS8yibb6piqj2x+tRVZOM6S6EERMMMus2c3 e2e@kibotos';

const DSA =
	'ssh-dss AAAAB3NzaC1kc3MAAACBANYmkZxMzYfgrvYgYYEjN9ZVayMVx0rxXu2bdFjt7SVKE3n7rd6e7y7mUNKTK7sG+7mpc6DDVf+gISyGpboq5QfTNPySJGTR7ApK9f1gC8XwS+NQvKcp2dWG83qO5DwpJuN+dcUV7cgnQW8h2kcwLNY7sJa4Sk3J9itjoIWl6jZBAAAAHQC0PGecQeiCKFXdZY2qdenjz042++3HWYVSx1TDAAAAgA1ZogE2qap69KahY5CckuvMA6dXUa15cIgnK/007/bZ6mcQgNY7oxv32+V3fgoXQinjNfOPPJVQK3GNC9VYsOaXjUPPp1QU8sr4AcAjS+EFWh8PaXdvwSNn3/CQUhAMr/biUEwMDXAyZlzo+OiHZ+a438nx9GuxMX2zJvl8STxlAAAAgDc9D6IkP8gLMxDoCdq4vFfH2Gpt2JfTJ0aiMnRWlk6PANXZmeeDT6lHg+HRdwq7ckqbYG0CotH82NSSg2zvobA9wAxrspz0Z+nZeWSMHQCCPVaTP4uh5E2leJR0e4Kheg3DBDlywfY0KXU9QiI3CmG0zJzz1hd6IkTUO06nTibD old@kibotos';

test('a repo:read token works as a bearer until it is revoked', async ({ page, playwright }) => {
	await signUp(page.request);
	const name = unique('ci');

	await page.goto('/settings/tokens');
	await page.getByLabel('Name').fill(name);
	await expect(page.getByLabel(/Read repositories/)).toBeChecked();
	await page.getByRole('button', { name: 'Create token' }).click();

	const secret = await page.getByLabel('New token').inputValue();
	expect(secret).toMatch(/^kbt_[A-Za-z0-9]{43}$/);
	await expect(page.getByText('You won’t be able to see it again.')).toBeVisible();

	const bearer = await playwright.request.newContext({
		baseURL: 'http://127.0.0.1:38110',
		extraHTTPHeaders: { authorization: `Bearer ${secret}` }
	});
	expect((await bearer.get('/api/v1/user/repos')).status()).toBe(200);

	await page.reload();
	await expect(page.getByLabel('New token')).toHaveCount(0);
	const row = page.getByRole('listitem').filter({ hasText: name });
	await expect(row.getByText('repo:read')).toBeVisible();
	const revoke = row.getByRole('button', { name: `Revoke ${name}` });
	await revoke.focus();
	await page.keyboard.press('Enter');
	await row.getByRole('button', { name: 'Cancel' }).focus();
	await page.keyboard.press('Enter');
	await expect(row.getByRole('button', { name: 'Cancel' })).toHaveCount(0);
	await expect(revoke).toBeFocused();
	await revoke.click();
	await revoke.click();
	await expect(page.getByText('You have no access tokens.')).toBeVisible();

	expect((await bearer.get('/api/v1/user/repos')).status()).toBe(401);
	await bearer.dispose();
});

test('add an SSH key, refuse duplicates and weak types, then delete it', async ({ page }) => {
	await signUp(page.request);
	await page.goto('/settings/keys');

	await page.getByLabel('Public key').fill(ED25519);
	await page.getByRole('button', { name: 'Add key' }).click();
	const row = page.getByRole('listitem').filter({ hasText: 'e2e@kibotos' });
	await expect(row.getByText(/^SHA256:/)).toHaveText(
		'SHA256:/S5HNj5MqU1z3J8fAeuyYOxj583glrCaEfDwh+FhgE4'
	);
	await expect(page.getByLabel('Public key')).toHaveValue('');

	await page.getByLabel('Public key').fill(ED25519);
	await page.getByRole('button', { name: 'Add key' }).click();
	await expect(page.getByText('That key is already in use.')).toBeVisible();

	await page.getByLabel('Public key').fill(DSA);
	await page.getByRole('button', { name: 'Add key' }).click();
	await expect(page.getByText(/That key type is too weak/)).toBeVisible();

	await row.getByRole('button', { name: 'Delete e2e@kibotos' }).click();
	await row.getByRole('button', { name: 'Delete e2e@kibotos' }).click();
	await expect(page.getByText('You have no SSH keys.')).toBeVisible();
});
