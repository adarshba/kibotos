import { expect, type APIRequestContext, type Page } from '@playwright/test';

export const ADMIN = {
	username: 'sysadmin',
	email: 'sysadmin@kibotos.test',
	password: 'admin-e2e-password'
};

export const PASSWORD = 'correct horse battery';

export const CSRF = { 'x-kibotos-csrf': '1' };

export const SSH_BIND = '127.0.0.1:38122';

let sequence = 0;

export const unique = (prefix: string) =>
	`${prefix}-${process.pid.toString(36)}-${(sequence++).toString(36)}`;

export const signUp = async (request: APIRequestContext, username = unique('user')) => {
	const response = await request.post('/api/v1/auth/signup', {
		headers: CSRF,
		data: { username, email: `${username}@kibotos.test`, password: PASSWORD }
	});
	expect(response.status()).toBe(201);
	return username;
};

export const signIn = async (request: APIRequestContext, login: string, password = PASSWORD) => {
	const response = await request.post('/api/v1/auth/login', {
		headers: CSRF,
		data: { login, password }
	});
	expect(response.status()).toBe(200);
};

export const createRepo = async (
	request: APIRequestContext,
	name: string,
	visibility: 'public' | 'private' = 'private'
) => {
	const response = await request.post('/api/v1/repos', {
		headers: CSRF,
		data: { name, visibility }
	});
	expect(response.status()).toBe(201);
};

export const accountMenu = (page: Page, username: string) =>
	page.getByRole('banner').locator('summary', { hasText: username });
