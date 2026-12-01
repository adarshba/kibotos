import type { Remote, Repo } from '#lib/types';

const compact = new Intl.NumberFormat('en', { notation: 'compact', maximumFractionDigits: 1 });

const relative = new Intl.RelativeTimeFormat('en', { numeric: 'always' });

const decimal = new Intl.NumberFormat('en', { maximumFractionDigits: 1 });

const byteUnits = ['B', 'KiB', 'MiB', 'GiB'] as const;

const units = [
	['year', 31_536_000],
	['month', 2_592_000],
	['week', 604_800],
	['day', 86_400],
	['hour', 3_600],
	['minute', 60]
] as const;

export const compactCount = (count: number) => compact.format(count);

export const byteSize = (bytes: number) => {
	const exponent = Math.min(byteUnits.length - 1, Math.floor(Math.log2(Math.max(bytes, 1)) / 10));
	return `${decimal.format(bytes / 1024 ** exponent)} ${byteUnits[exponent]}`;
};

export const relativeTime = (iso: string, now = Date.now()) => {
	const seconds = Math.round((Date.parse(iso) - now) / 1000);
	const match = units.find(([, size]) => Math.abs(seconds) >= size);
	if (!match) return 'just now';
	const [unit, size] = match;
	return relative.format(Math.round(seconds / size), unit);
};

export const httpLabel = ({ protocol }: Pick<URL, 'protocol'>) =>
	protocol === 'https:' ? 'HTTPS' : 'HTTP';

export const remoteUrl = (
	remote: Remote,
	{ owner, name }: Pick<Repo, 'owner' | 'name'>,
	{ origin, hostname }: Pick<URL, 'origin' | 'hostname'>,
	sshPort: number
) =>
	remote === 'http'
		? `${origin}/${owner}/${name}.git`
		: `ssh://git@${hostname}${sshPort === 22 ? '' : `:${sshPort}`}/${owner}/${name}.git`;
