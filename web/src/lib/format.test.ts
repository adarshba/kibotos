import { describe, expect, test } from 'bun:test';
import { compactCount, relativeTime } from './format.ts';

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
