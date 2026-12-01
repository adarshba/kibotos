import { afterAll, beforeAll, expect, test } from 'bun:test';
import { createServer, type ViteDevServer } from 'vite';

const backend = Bun.serve({
	hostname: '127.0.0.1',
	port: 0,
	fetch: (request) => new Response(`backend ${new URL(request.url).pathname}`)
});

let vite: ViteDevServer;
let origin: string;

beforeAll(async () => {
	process.env.KIBOTOS_BIND = `127.0.0.1:${backend.port}`;
	vite = await createServer({
		configFile: `${import.meta.dir}/../vite.config.ts`,
		logLevel: 'silent',
		server: { host: '127.0.0.1', port: 0 }
	});
	await vite.listen();
	origin = vite.resolvedUrls?.local[0] ?? '';
});

afterAll(async () => {
	await vite.close();
	await backend.stop();
});

const fetchPage = async (path: string) =>
	(await fetch(new URL(path, origin), { headers: { accept: 'text/html' } })).text();

test('dev server proxies only api and probe paths to the backend', async () => {
	for (const path of ['/api', '/api?page=2', '/api/v1/repos', '/healthz', '/readyz?probe=1']) {
		expect(await fetchPage(path)).toBe(`backend ${new URL(path, origin).pathname}`);
	}
	for (const path of ['/apiary/honey', '/api-team/web', '/healthzone/x', '/readyzz/x']) {
		expect(await fetchPage(path)).toContain('<!doctype html>');
	}
});
