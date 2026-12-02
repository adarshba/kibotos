import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { expect, type APIRequestContext, type Page } from '@playwright/test';

export const ADMIN = {
	username: 'sysadmin',
	email: 'sysadmin@kibotos.test',
	password: 'admin-e2e-password'
};

export const PASSWORD = 'correct horse battery';

export const CSRF = { 'x-kibotos-csrf': '1' };

export const ORIGIN = 'http://127.0.0.1:38110';

export const SSH_BIND = '127.0.0.1:38122';

export const RECEIVER = 'http://127.0.0.1:38150';

export const BITBUCKET = {
	url: 'http://127.0.0.1:38160',
	token: 'BBDC-e2e-0f3c9a7d51b24e68a1c5d7e9b3f80264',
	project: 'PRJ'
};

export const received = async (path: string) => {
	const response = await fetch(`${RECEIVER}/_received`);
	const hits = (await response.json()) as {
		path: string;
		headers: Record<string, string>;
		body: string;
	}[];
	return hits.filter((hit) => hit.path === path);
};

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

export const createToken = async (
	page: Page,
	scope: 'Read repositories' | 'Read and write repositories'
) => {
	await page.goto('/settings/tokens');
	await page.getByLabel('Name').fill(unique('git'));
	for (const option of ['Read repositories', 'Read and write repositories'] as const) {
		await page.getByRole('checkbox', { name: option }).setChecked(option === scope);
	}
	await page.getByRole('button', { name: 'Create token' }).click();
	return page.getByLabel('New token').inputValue();
};

export const accountMenu = (page: Page, username: string) =>
	page.getByRole('banner').locator('summary', { hasText: username });

const sandboxes: string[] = [];

process.once('exit', () => {
	for (const home of sandboxes) rmSync(home, { recursive: true, force: true });
});

export const sandbox = () => {
	const home = mkdtempSync(path.join(tmpdir(), 'kibotos-git-'));
	sandboxes.push(home);
	const env = {
		PATH: process.env.PATH ?? '',
		HOME: home,
		GIT_CONFIG_NOSYSTEM: '1',
		GIT_TERMINAL_PROMPT: '0',
		GIT_ASKPASS: 'true',
		GIT_AUTHOR_NAME: 'E2E',
		GIT_AUTHOR_EMAIL: 'e2e@kibotos.test',
		GIT_COMMITTER_NAME: 'E2E',
		GIT_COMMITTER_EMAIL: 'e2e@kibotos.test'
	};
	const run = (command: string, args: string[], cwd = home, extra: NodeJS.ProcessEnv = {}) =>
		spawnSync(command, args, { cwd, env: { ...env, ...extra }, encoding: 'utf8' });
	const sshCommand = (key: string) =>
		[
			'ssh -F /dev/null',
			`-i ${path.join(home, key)}`,
			'-o IdentitiesOnly=yes',
			'-o BatchMode=yes',
			`-o UserKnownHostsFile=${path.join(home, 'known_hosts')}`,
			'-o StrictHostKeyChecking=accept-new'
		].join(' ');
	const keygen = (key: string) => {
		expect(run('ssh-keygen', ['-q', '-t', 'ed25519', '-N', '', '-C', key, '-f', key]).status).toBe(
			0
		);
		return readFileSync(path.join(home, `${key}.pub`), 'utf8').trim();
	};
	const git = (args: string[], cwd = home, key = 'id_ed25519') =>
		run('git', args, cwd, { GIT_SSH_COMMAND: sshCommand(key) });
	const ok = (args: string[], cwd = home, key?: string) => {
		const done = git(args, cwd, key);
		expect(done.status, `git ${args.join(' ')}\n${done.stderr}`).toBe(0);
		return done;
	};
	const write = (dir: string, file: string, body: string | Buffer) => {
		const target = path.join(home, dir, file);
		mkdirSync(path.dirname(target), { recursive: true });
		writeFileSync(target, body);
	};
	const commitAll = (dir: string, message: string) => {
		const cwd = path.join(home, dir);
		ok(['add', '--all'], cwd);
		ok(['commit', '--quiet', '--message', message], cwd);
	};
	return { home, git, ok, keygen, write, commitAll, dir: (name: string) => path.join(home, name) };
};
