import { describe, expect, test } from 'bun:test';

const css = await Bun.file(new URL('./app.css', import.meta.url)).text();

const tokens = (block: string) =>
	Object.fromEntries(
		[...block.matchAll(/--color-([\w-]+):\s*(#[0-9a-f]{6});/g)].map(([, name, hex]) => [name, hex])
	);

const light = tokens(css.slice(css.indexOf('@theme'), css.indexOf('@layer base')));
const dark = {
	...light,
	...tokens(css.slice(css.indexOf('prefers-color-scheme: dark'), css.indexOf('body {')))
};

const luminance = (hex: string) => {
	const [r, g, b] = [1, 3, 5].map((at) => {
		const channel = parseInt(hex.slice(at, at + 2), 16) / 255;
		return channel <= 0.03928 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
	});
	return 0.2126 * r + 0.7152 * g + 0.0722 * b;
};

const contrast = (one: string, two: string) => {
	const [high, low] = [luminance(one), luminance(two)].sort((a, b) => b - a);
	return (high + 0.05) / (low + 0.05);
};

describe.each([
	['light', light],
	['dark', dark]
])('%s theme', (_, theme: Record<string, string>) => {
	test.each([
		['warn', 'canvas', 4.5],
		['warn', 'surface', 4.5],
		['warn', 'band', 4.5],
		['surface', 'warn', 4.5],
		['on-accent', 'accent', 4.5],
		['field-line', 'canvas', 3],
		['field-line', 'surface', 3]
	])('%s on %s reaches %d:1', (front, back, least) => {
		expect(contrast(theme[front], theme[back])).toBeGreaterThanOrEqual(least);
	});
});
