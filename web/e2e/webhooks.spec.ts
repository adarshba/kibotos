import { createHmac } from 'node:crypto';
import { expect, test } from '@playwright/test';
import {
	ORIGIN,
	RECEIVER,
	createRepo,
	createToken,
	received,
	sandbox,
	signUp,
	unique
} from './fixtures.ts';

test('a push hook delivers a signed payload, logs the response and redelivers it', async ({
	page
}) => {
	const owner = await signUp(page.request);
	const name = unique('hooked');
	await createRepo(page.request, name);
	const token = await createToken(page, 'Read and write repositories');
	const path = `/hooks/${unique('push')}`;
	const secret = 'e2e-webhook-secret-0123';

	await page.goto(`/${owner}/${name}/settings/webhooks`);
	await page.getByLabel('Payload URL').fill(`${RECEIVER}${path}`);
	await page.getByLabel('Secret', { exact: true }).fill(secret);
	await page.getByRole('button', { name: 'Add webhook' }).click();
	await expect(page.getByLabel('Webhook secret')).toHaveValue(secret);

	const box = sandbox();
	const url = new URL(`/${owner}/${name}.git`, ORIGIN);
	url.username = owner;
	url.password = token;
	box.ok(['clone', '--quiet', url.toString(), 'work']);
	box.ok(['symbolic-ref', 'HEAD', 'refs/heads/main'], box.dir('work'));
	box.write('work', 'README.md', '# hooked\n');
	box.commitAll('work', 'First commit');
	box.ok(['push', '--quiet', 'origin', 'main'], box.dir('work'));

	await expect.poll(async () => (await received(path)).length, { timeout: 15_000 }).toBe(1);
	const [first] = await received(path);
	expect(first?.headers['x-kibotos-event']).toBe('push');
	expect(first?.headers['user-agent']).toBe('kibotos-hookshot');
	expect(first?.headers['x-kibotos-signature-256']).toBe(
		`sha256=${createHmac('sha256', secret)
			.update(first?.body ?? '')
			.digest('hex')}`
	);
	expect((JSON.parse(first?.body ?? '{}') as { ref: string }).ref).toBe('refs/heads/main');

	await page.getByRole('link', { name: `${RECEIVER}${path}` }).click();
	const delivery = page.locator('summary').filter({ hasText: 'push' }).first();
	await expect(delivery).toContainText('Succeeded');
	await expect(delivery).toContainText('200');
	await delivery.click();
	await expect(page.getByText('x-kibotos-delivery', { exact: false }).first()).toBeVisible();
	await page.getByRole('button', { name: 'Redeliver' }).click();

	await expect.poll(async () => (await received(path)).length, { timeout: 15_000 }).toBe(2);
	const [, again] = await received(path);
	expect(again?.body).toBe(first?.body);
	expect(again?.headers['x-kibotos-delivery']).not.toBe(first?.headers['x-kibotos-delivery']);
});

test('a hook to a loopback address outside the allow-list is refused', async ({ page }) => {
	const owner = await signUp(page.request);
	const name = unique('ssrf');
	await createRepo(page.request, name);

	await page.goto(`/${owner}/${name}/settings/webhooks`);
	await page.getByLabel('Payload URL').fill('http://127.0.0.2:38151/');
	await page.getByRole('button', { name: 'Add webhook' }).click();
	await expect(page.getByLabel('Payload URL')).toHaveAttribute('aria-invalid', 'true');
	await expect(page.getByLabel('Payload URL')).toHaveAccessibleDescription(/a loopback address/);
	await expect(page.getByText('This repository has no webhooks.')).toBeVisible();
});
