import { spawn, spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import type { FullConfig } from '@playwright/test';
import { ADMIN, SSH_BIND } from './fixtures.ts';

const run = (command: string, args: string[], env: NodeJS.ProcessEnv = {}, input?: string) => {
	const done = spawnSync(command, args, {
		env: { ...process.env, ...env },
		input,
		encoding: 'utf8'
	});
	if (done.status !== 0) {
		throw new Error(`${command} ${args.join(' ')} failed:\n${done.stderr || done.error?.message}`);
	}
};

const waitUntilReady = async (url: string, server: ReturnType<typeof spawn>) => {
	for (let attempt = 0; attempt < 300; attempt++) {
		if (server.exitCode !== null) throw new Error(`kibotos serve exited with ${server.exitCode}`);
		const ready = await fetch(url).then(
			(response) => response.ok,
			() => false
		);
		if (ready) return;
		await new Promise((wake) => setTimeout(wake, 100));
	}
	throw new Error(`kibotos did not answer ${url} within 30 seconds`);
};

export default async (config: FullConfig) => {
	const bin = path.resolve(
		process.env.KIBOTOS_BIN ?? path.join(import.meta.dirname, '../../target/release/kibotos')
	);
	const database = new URL(
		process.env.DATABASE_URL ?? 'postgres://kibotos:kibotos@127.0.0.1:55432/kibotos'
	);
	const maintenance = database.toString();
	database.pathname = `/kibotos_e2e_${process.pid}`;
	const name = database.pathname.slice(1);
	const dataDir = mkdtempSync(path.join(tmpdir(), 'kibotos-e2e-'));
	const env = {
		KIBOTOS_DATABASE_URL: database.toString(),
		KIBOTOS_DATA_DIR: dataDir,
		KIBOTOS_BIND: new URL(config.projects[0]?.use.baseURL ?? '').host,
		KIBOTOS_SSH_BIND: SSH_BIND,
		KIBOTOS_SIGNUP: 'open'
	};

	run('createdb', [`--maintenance-db=${maintenance}`, name]);
	let server: ReturnType<typeof spawn> | undefined;
	const teardown = async () => {
		if (server && server.exitCode === null) {
			const exited = new Promise((wake) => server?.once('exit', wake));
			server.kill('SIGTERM');
			await exited;
		}
		run('dropdb', [`--maintenance-db=${maintenance}`, '--force', '--if-exists', name]);
		rmSync(dataDir, { recursive: true, force: true });
	};

	try {
		run(bin, ['migrate'], env);
		run(
			bin,
			['admin', 'create-user', '--username', ADMIN.username, '--email', ADMIN.email, '--admin'],
			env,
			`${ADMIN.password}\n`
		);
		server = spawn(bin, ['serve'], { env: { ...process.env, ...env }, stdio: 'inherit' });
		await waitUntilReady(`http://${env.KIBOTOS_BIND}/readyz`, server);
	} catch (error) {
		await teardown();
		throw error;
	}
	return teardown;
};
