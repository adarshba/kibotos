import { describe, expect, test } from 'bun:test';
import type { CommitSummary } from '#lib/types';
import {
	byDay,
	byteSize,
	calendarDate,
	compactCount,
	duration,
	endpointsByTag,
	headerLines,
	httpLabel,
	importCounts,
	labelText,
	marks,
	refName,
	relativeTime,
	remoteUrl,
	starter
} from './format.ts';

describe('compactCount', () => {
	test('keeps small counts exact', () => {
		expect(compactCount(0)).toBe('0');
		expect(compactCount(999)).toBe('999');
	});

	test('shortens thousands and millions to one decimal', () => {
		expect(compactCount(1_000)).toBe('1K');
		expect(compactCount(1_240)).toBe('1.2K');
		expect(compactCount(3_400_000)).toBe('3.4M');
	});
});

describe('relativeTime', () => {
	const now = Date.parse('2026-12-01T12:00:00Z');

	test('says just now under a minute', () => {
		expect(relativeTime('2026-12-01T11:59:30Z', now)).toBe('just now');
	});

	test('picks the largest whole unit', () => {
		expect(relativeTime('2026-12-01T11:15:00Z', now)).toBe('45 minutes ago');
		expect(relativeTime('2026-12-01T09:00:00Z', now)).toBe('3 hours ago');
		expect(relativeTime('2026-11-30T12:00:00Z', now)).toBe('1 day ago');
		expect(relativeTime('2026-11-17T12:00:00Z', now)).toBe('2 weeks ago');
		expect(relativeTime('2025-11-01T12:00:00Z', now)).toBe('1 year ago');
	});

	test('rounds to the nearest whole unit instead of naming a calendar day or year', () => {
		expect(relativeTime('2026-11-29T13:00:00Z', now)).toBe('2 days ago');
		expect(relativeTime('2024-12-15T12:00:00Z', now)).toBe('2 years ago');
	});

	test('handles timestamps in the future', () => {
		expect(relativeTime('2026-12-01T14:00:00Z', now)).toBe('in 2 hours');
	});
});

describe('byteSize', () => {
	test('names bytes, then binary units with one decimal', () => {
		expect(byteSize(0)).toBe('0 B');
		expect(byteSize(1_023)).toBe('1,023 B');
		expect(byteSize(1_536)).toBe('1.5 KiB');
		expect(byteSize(1_048_576)).toBe('1 MiB');
		expect(byteSize(5 * 1024 ** 4)).toBe('5,120 GiB');
	});
});

describe('clone URLs', () => {
	const repo = { owner: 'mira', name: 'dotfiles' };

	test('the HTTP remote follows the page origin and its label follows the scheme', () => {
		const local = new URL('http://127.0.0.1:38110/mira/dotfiles');
		expect(remoteUrl('http', repo, local, 2222)).toBe('http://127.0.0.1:38110/mira/dotfiles.git');
		expect(httpLabel(local)).toBe('HTTP');
		expect(httpLabel(new URL('https://git.example.test/'))).toBe('HTTPS');
	});

	test('the SSH remote uses the server port and drops the default one', () => {
		const site = new URL('https://git.example.test/mira/dotfiles');
		expect(remoteUrl('ssh', repo, site, 38122)).toBe(
			'ssh://git@git.example.test:38122/mira/dotfiles.git'
		);
		expect(remoteUrl('ssh', repo, site, 22)).toBe('ssh://git@git.example.test/mira/dotfiles.git');
	});
});

describe('byDay', () => {
	const person = (time: string) => ({ name: 'Mira', email: 'mira@kibotos.test', time });
	const commit = (sha: string, committed: string, authored = committed): CommitSummary => ({
		sha,
		short: sha.slice(0, 7),
		subject: sha,
		author: person(authored),
		committer: person(committed),
		parents: []
	});

	test('groups by the committer date in the viewer’s zone, keeping log order', () => {
		const days = byDay(
			[
				commit('c', '2026-12-01T19:00:00Z', '2026-11-01T10:00:00Z'),
				commit('b', '2026-12-01T17:00:00Z'),
				commit('a', '2026-11-30T20:00:00Z')
			],
			'Asia/Kolkata'
		);
		expect(days.map(({ label, commits }) => [label, commits.map(({ sha }) => sha)])).toEqual([
			['Wed, Dec 2, 2026', ['c']],
			['Tue, Dec 1, 2026', ['b', 'a']]
		]);
	});

	test('a day interrupted by an older commit gets a second heading instead of reordering', () => {
		const days = byDay(
			[
				commit('c', '2026-12-01T12:00:00Z'),
				commit('b', '2026-11-30T12:00:00Z'),
				commit('a', '2026-12-01T09:00:00Z')
			],
			'UTC'
		);
		expect(days.map(({ commits }) => commits.map(({ sha }) => sha))).toEqual([['c'], ['b'], ['a']]);
	});
});

describe('labelText', () => {
	test('dark text on light labels and light text on dark ones', () => {
		expect(labelText('#ffffff')).toBe('#111111');
		expect(labelText('#fbca04')).toBe('#111111');
		expect(labelText('#000000')).toBe('#ffffff');
		expect(labelText('#b60205')).toBe('#ffffff');
		expect(labelText('#0052cc')).toBe('#ffffff');
	});
});

describe('calendarDate', () => {
	test('shows a due date as that calendar day in every time zone', () => {
		expect(calendarDate('2026-12-31')).toBe('Dec 31, 2026');
		expect(calendarDate('2027-01-01')).toBe('Jan 1, 2027');
	});
});

describe('duration', () => {
	const now = Date.parse('2026-12-01T12:00:00Z');

	test('shows seconds, then minutes and seconds, then hours and minutes', () => {
		expect(duration('2026-12-01T11:59:57Z', '2026-12-01T12:00:00Z')).toBe('3s');
		expect(duration('2026-12-01T11:58:55Z', '2026-12-01T12:00:00Z')).toBe('1m 5s');
		expect(duration('2026-12-01T09:58:00Z', '2026-12-01T12:00:00Z')).toBe('2h 2m');
	});

	test('measures an unfinished run up to now and never goes negative', () => {
		expect(duration('2026-12-01T11:59:30Z', null, now)).toBe('30s');
		expect(duration('2026-12-01T12:00:05Z', null, now)).toBe('0s');
	});
});

describe('marks', () => {
	test('marks every case-insensitive occurrence and keeps the original letters', () => {
		expect(marks('Zebra and zebra', 'ZEBRA')).toEqual([
			{ text: 'Zebra', hit: true },
			{ text: ' and ', hit: false },
			{ text: 'zebra', hit: true }
		]);
	});

	test('text without the needle, or an empty needle, is one plain segment', () => {
		expect(marks('fn main()', 'zebra')).toEqual([{ text: 'fn main()', hit: false }]);
		expect(marks('fn main()', '')).toEqual([{ text: 'fn main()', hit: false }]);
	});

	test('text whose lowercase changes length falls back to exact matching', () => {
		expect(marks('İstanbul zebra', 'zebra')).toEqual([
			{ text: 'İstanbul ', hit: false },
			{ text: 'zebra', hit: true }
		]);
	});
});

describe('webhook deliveries', () => {
	test('headers read one per line', () => {
		expect(headerLines({ 'X-Kibotos-Event': 'push', 'Content-Type': 'application/json' })).toBe(
			'X-Kibotos-Event: push\nContent-Type: application/json'
		);
	});
});

describe('OpenAPI', () => {
	test('a $ref names the schema it points at', () => {
		expect(refName('#/components/schemas/RepoRequest')).toBe('RepoRequest');
	});

	test('operations group by tag in tag order, untagged ones under other', () => {
		const tags = endpointsByTag({
			openapi: '3.1.0',
			info: { title: 'kibotos', version: '0.1.0' },
			paths: {
				'/api/v1/repos': {
					get: { tags: ['repos'], operationId: 'list_repos' },
					post: { tags: ['repos'], operationId: 'create_repo' }
				},
				'/api/v1/meta': { get: { operationId: 'meta' } },
				'/api/v1/auth/login': { post: { tags: ['auth'], operationId: 'login' } }
			}
		});
		expect(
			tags.map(({ tag, endpoints }) => [
				tag,
				endpoints.map(({ method, operation }) => `${method} ${operation.operationId}`)
			])
		).toEqual([
			['auth', ['post login']],
			['other', ['get meta']],
			['repos', ['get list_repos', 'post create_repo']]
		]);
	});
});

describe('importCounts', () => {
	test('lists what an item brought over, singular or plural, and leaves out zeros', () => {
		expect(importCounts({ comments: 3, tasks: 1, reviews: 0, events: 2 })).toBe(
			'3 comments · 1 task · 2 events'
		);
		expect(importCounts({})).toBe('');
	});
});

describe('starter', () => {
	test('names who started an import, and a CLI run by where it ran', () => {
		expect(starter({ via: 'api', created_by: 'root' })).toBe('by root');
		expect(starter({ via: 'api', created_by: null })).toBe('by a deleted user');
		expect(starter({ via: 'cli', created_by: null })).toBe('from the command line');
	});
});
