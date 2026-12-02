import { spawn, spawnSync } from 'node:child_process';
import { existsSync, mkdtempSync, rmSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import path from 'node:path';
import type { FullConfig } from '@playwright/test';
import { ADMIN, BITBUCKET, RECEIVER, SSH_BIND } from './fixtures.ts';

const run = (command: string, args: string[], env: NodeJS.ProcessEnv = {}, input?: string) => {
	const done = spawnSync(command, args, {
		env: { ...process.env, ...env },
		input,
		encoding: 'utf8'
	});
	if (done.status !== 0) {
		throw new Error(`${command} ${args.join(' ')} failed:\n${done.stderr || done.error?.message}`);
	}
	return done.stdout;
};

const receive = async () => {
	const hits: { path: string; headers: Record<string, string>; body: string }[] = [];
	const server = createServer((request, response) => {
		const chunks: Buffer[] = [];
		request.on('data', (chunk: Buffer) => chunks.push(chunk));
		request.on('end', () => {
			if (request.method === 'GET' && request.url === '/_received') {
				response.setHeader('content-type', 'application/json');
				response.end(JSON.stringify(hits));
				return;
			}
			hits.push({
				path: request.url ?? '',
				headers: Object.fromEntries(
					Object.entries(request.headers).map(([name, value]) => [name, String(value)])
				),
				body: Buffer.concat(chunks).toString('utf8')
			});
			response.end('ok');
		});
	});
	const { hostname, port } = new URL(RECEIVER);
	await new Promise<void>((ready) => server.listen(Number(port), hostname, ready));
	return server;
};

const waitUntilReady = async (
	url: string,
	server: ReturnType<typeof spawn>,
	headers: HeadersInit = {}
) => {
	for (let attempt = 0; attempt < 300; attempt++) {
		if (server.exitCode !== null) throw new Error(`${url} server exited with ${server.exitCode}`);
		const ready = await fetch(url, { headers }).then(
			(response) => response.ok,
			() => false
		);
		if (ready) return;
		await new Promise((wake) => setTimeout(wake, 100));
	}
	throw new Error(`nothing answered ${url} within 30 seconds`);
};

export default async (config: FullConfig) => {
	const bin = path.resolve(
		process.env.KIBOTOS_BIN ?? path.join(import.meta.dirname, '../../target/release/kibotos')
	);
	const runnerBin = path.join(path.dirname(bin), 'kibotos-runner');
	const mockBin = path.join(path.dirname(bin), 'examples', 'mock_bitbucket');
	const missing = [bin, runnerBin, mockBin].filter((file) => !existsSync(file));
	if (missing.length > 0) {
		throw new Error(
			`${missing.join(', ')} not found; run \`make e2e\`, which builds the release binaries and the Bitbucket mock`
		);
	}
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
		KIBOTOS_SIGNUP: 'open',
		KIBOTOS_WEBHOOK_ALLOW: `${new URL(RECEIVER).hostname}/32`
	};

	run('createdb', [`--maintenance-db=${maintenance}`, name]);
	let server: ReturnType<typeof spawn> | undefined;
	let runner: ReturnType<typeof spawn> | undefined;
	let bitbucket: ReturnType<typeof spawn> | undefined;
	const receiver = await receive();
	const stop = async (child: ReturnType<typeof spawn> | undefined) => {
		if (!child || child.exitCode !== null) return;
		const exited = new Promise((wake) => child.once('exit', wake));
		child.kill('SIGTERM');
		await exited;
	};
	const teardown = async () => {
		await stop(runner);
		await stop(bitbucket);
		await stop(server);
		await new Promise((closed) => receiver.close(closed));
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
		bitbucket = spawn(mockBin, [new URL(BITBUCKET.url).host], {
			env: { ...process.env, KIBOTOS_MOCK_TOKEN: BITBUCKET.token },
			stdio: 'inherit'
		});
		await waitUntilReady(`${BITBUCKET.url}/rest/api/1.0/application-properties`, bitbucket, {
			authorization: `Bearer ${BITBUCKET.token}`
		});
		server = spawn(bin, ['serve'], { env: { ...process.env, ...env }, stdio: 'inherit' });
		await waitUntilReady(`http://${env.KIBOTOS_BIND}/readyz`, server);
		const token = run(bin, ['runner-token', 'create', '--name', 'e2e'], env).trimEnd();
		if (!/^kbr_[0-9A-Za-z]{43}$/.test(token)) {
			throw new Error('kibotos runner-token create printed more than its kbr_ token');
		}
		runner = spawn(runnerBin, [], {
			env: {
				...process.env,
				KIBOTOS_SERVER_URL: `http://${env.KIBOTOS_BIND}`,
				KIBOTOS_RUNNER_TOKEN: token,
				KIBOTOS_RUNNER_EXECUTOR: 'process',
				KIBOTOS_RUNNER_POLL_SECS: '1',
				KIBOTOS_RUNNER_CONCURRENCY: '4'
			},
			stdio: 'inherit'
		});
	} catch (error) {
		await teardown();
		throw error;
	}
	return teardown;
};
