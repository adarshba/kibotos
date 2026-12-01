import { isRedirect } from '@sveltejs/kit';
import { afterEach, beforeEach, describe, expect, mock, test } from 'bun:test';

const navigations: string[] = [];

await mock.module('$app/navigation', () => ({
	goto: (url: string) => {
		navigations.push(url);
		return Promise.resolve();
	}
}));
await mock.module('$app/paths', () => ({ resolve: (path: string) => path }));

const { api, ApiError, safeNext } = await import('./api.ts');

const requests: Request[] = [];
let reply: () => Response | Promise<Response>;
const realFetch = globalThis.fetch;
const here = new URL('http://kibotos.test/settings/tokens');

beforeEach(() => {
	requests.length = 0;
	navigations.length = 0;
	globalThis.fetch = Object.assign(
		async (input: RequestInfo | URL, init?: RequestInit) => {
			requests.push(
				new Request(
					new URL(input instanceof Request ? input.url : input, 'http://kibotos.test'),
					init
				)
			);
			return reply();
		},
		{ preconnect: realFetch.preconnect }
	);
	Object.assign(globalThis, { location: { pathname: '/settings/tokens', search: '?tab=1' } });
});

afterEach(() => {
	globalThis.fetch = realFetch;
});

const failWith = (status: number, error: object, headers: HeadersInit = {}) =>
	(reply = () => Response.json({ error }, { status, headers }));

const caught = async (promise: Promise<unknown>) => {
	try {
		await promise;
	} catch (error) {
		if (error instanceof ApiError) return error;
		throw error;
	}
	throw new Error('expected the call to fail');
};

describe('safeNext', () => {
	test('keeps paths on this site', () => {
		expect(safeNext('/mira/dotfiles/settings?tab=1')).toBe('/mira/dotfiles/settings?tab=1');
	});

	test('falls back to the dashboard for anything that could leave the site', () => {
		for (const next of [null, '', 'https://evil.test', '//evil.test', '/\\evil.test', 'mira']) {
			expect(safeNext(next)).toBe('/');
		}
	});
});

describe('requests', () => {
	test('reads send no CSRF header and mutations send it with a JSON body', async () => {
		reply = () => Response.json([]);
		await api.tokens(here);
		reply = () => new Response(null, { status: 204 });
		await api.revokeToken(7);
		reply = () => Response.json({ id: 1 }, { status: 201 });
		await api.createRepo({ name: 'dotfiles', visibility: 'public' });

		const [read, revoke, create] = requests;
		expect(read?.method).toBe('GET');
		expect(read?.headers.has('x-kibotos-csrf')).toBe(false);
		expect(revoke?.method).toBe('DELETE');
		expect(new URL(revoke?.url ?? '').pathname).toBe('/api/v1/user/tokens/7');
		expect(revoke?.headers.get('x-kibotos-csrf')).toBe('1');
		expect(create?.headers.get('content-type')).toBe('application/json');
		expect(await create?.json()).toEqual({ name: 'dotfiles', visibility: 'public' });
	});

	test('encodes owner and repo names into the path', async () => {
		reply = () => Response.json({});
		await api.repo('mira', 'a b');
		expect(new URL(requests[0]?.url ?? '').pathname).toBe('/api/v1/repos/mira/a%20b');
	});
});

describe('errors', () => {
	test('a known conflict gets a readable message on the field it concerns', async () => {
		failWith(409, { code: 'key_taken', message: 'fingerprint exists' });
		const error = await caught(api.addKey({ key: 'ssh-ed25519 AAAA' }));
		expect(error.status).toBe(409);
		expect(error.code).toBe('key_taken');
		expect(error.field).toBe('key');
		expect(error.message).toContain('already in use');
	});

	test('validation errors keep the server message and field', async () => {
		failWith(422, { code: 'invalid', message: "name 'new' is reserved", field: 'name' });
		const error = await caught(api.createRepo({ name: 'new' }));
		expect(error.message).toBe("name 'new' is reserved");
		expect(error.field).toBe('name');
	});

	test('rate limiting says how long to wait', async () => {
		failWith(429, { code: 'rate_limited', message: 'slow down' }, { 'retry-after': '840' });
		const error = await caught(api.login({ login: 'mira', password: 'wrong' }));
		expect(error.message).toBe('Too many attempts. Try again in 14 minutes.');
	});

	test('a body that is not an API error still fails with the status', async () => {
		reply = () => new Response('<html>Bad gateway</html>', { status: 502 });
		const error = await caught(api.tokens(here));
		expect(error.status).toBe(502);
		expect(error.message).toContain('502');
	});

	test('an unreachable server fails as a network error', async () => {
		reply = () => {
			throw new TypeError('fetch failed');
		};
		const error = await caught(api.repos(1));
		expect(error.code).toBe('network');
	});
});

describe('signing in again', () => {
	test('a session lost mid-form sends the user to sign in and back to where they were', async () => {
		failWith(401, { code: 'unauthenticated', message: 'sign in' });
		await caught(api.revokeToken(7));
		expect(navigations).toEqual(['/login?next=%2Fsettings%2Ftokens%3Ftab%3D1']);
	});

	test('a session lost while loading a page redirects that load to sign in instead of navigating', async () => {
		failWith(401, { code: 'unauthenticated', message: 'sign in' });
		const thrown: unknown = await api
			.keys(new URL('http://kibotos.test/settings/keys?tab=2'))
			.catch((error: unknown) => error);
		expect(isRedirect(thrown) && thrown.location).toBe('/login?next=%2Fsettings%2Fkeys%3Ftab%3D2');
		expect(navigations).toEqual([]);
	});

	test('wrong credentials and an anonymous viewer stay on the page', async () => {
		failWith(401, { code: 'bad_credentials', message: 'nope' });
		expect((await caught(api.login({ login: 'mira', password: 'x' }))).message).toBe(
			'That username or password is wrong.'
		);
		failWith(401, { code: 'unauthenticated', message: 'sign in' });
		await caught(api.viewer());
		expect(navigations).toEqual([]);
	});
});
