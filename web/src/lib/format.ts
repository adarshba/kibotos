import { SSH_PORT } from '#lib/constants.ts';
import type { Remote, Repo } from '#lib/types';

const compact = new Intl.NumberFormat('en', { notation: 'compact', maximumFractionDigits: 1 });

const relative = new Intl.RelativeTimeFormat('en', { numeric: 'always' });

const units = [
	['year', 31_536_000],
	['month', 2_592_000],
	['week', 604_800],
	['day', 86_400],
	['hour', 3_600],
	['minute', 60]
] as const;

export const compactCount = (count: number) => compact.format(count);

export const relativeTime = (iso: string, now = Date.now()) => {
	const seconds = Math.round((Date.parse(iso) - now) / 1000);
	const match = units.find(([, size]) => Math.abs(seconds) >= size);
	if (!match) return 'just now';
	const [unit, size] = match;
	return relative.format(Math.round(seconds / size), unit);
};

export const remoteUrl = (
	remote: Remote,
	{ owner, name }: Repo,
	{ origin, hostname }: Pick<URL, 'origin' | 'hostname'>
) =>
	remote === 'https'
		? `${origin}/${owner}/${name}.git`
		: `ssh://git@${hostname}:${SSH_PORT}/${owner}/${name}.git`;
