import type { CommitSummary, Remote, Repo } from '#lib/types';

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

export const byDay = <T extends CommitSummary>(commits: T[], timeZone?: string) => {
	const key = new Intl.DateTimeFormat('en-CA', { timeZone, dateStyle: 'short' });
	const label = new Intl.DateTimeFormat('en', {
		timeZone,
		weekday: 'short',
		day: 'numeric',
		month: 'short',
		year: 'numeric'
	});
	const days: { day: string; label: string; commits: T[] }[] = [];
	for (const commit of commits) {
		const time = new Date(commit.committer.time);
		const day = key.format(time);
		const last = days.at(-1);
		if (last?.day === day) last.commits.push(commit);
		else days.push({ day, label: label.format(time), commits: [commit] });
	}
	return days;
};

const channel = (hex: string) => {
	const value = Number.parseInt(hex, 16) / 255;
	return value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
};

export const labelText = (color: string) => {
	const [r, g, b] = [1, 3, 5].map((start) => channel(color.slice(start, start + 2)));
	const luminance = 0.2126 * (r ?? 0) + 0.7152 * (g ?? 0) + 0.0722 * (b ?? 0);
	return (luminance + 0.05) / 0.05 >= 1.05 / (luminance + 0.05) ? '#111111' : '#ffffff';
};

const calendar = new Intl.DateTimeFormat('en', {
	timeZone: 'UTC',
	day: 'numeric',
	month: 'short',
	year: 'numeric'
});

export const calendarDate = (date: string) => calendar.format(new Date(`${date}T00:00:00Z`));

export const duration = (from: string, to: string | null, now = Date.now()) => {
	const seconds = Math.max(0, Math.round(((to ? Date.parse(to) : now) - Date.parse(from)) / 1000));
	const hours = Math.floor(seconds / 3600);
	const minutes = Math.floor((seconds % 3600) / 60);
	if (hours) return `${hours}h ${minutes}m`;
	if (minutes) return `${minutes}m ${seconds % 60}s`;
	return `${seconds}s`;
};
