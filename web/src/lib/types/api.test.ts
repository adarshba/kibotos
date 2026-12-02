import { expect, test } from 'bun:test';
import { format, resolveConfig } from 'prettier';

test('api.ts is generated from the committed openapi.json', async () => {
	const web = `${import.meta.dir}/../../..`;
	const generated = Bun.spawnSync(
		['bun', 'x', 'openapi-typescript', 'openapi.json', '--default-non-nullable', 'false'],
		{
			cwd: web,
			stderr: 'pipe'
		}
	);
	expect(generated.exitCode).toBe(0);
	const file = `${import.meta.dir}/api.ts`;
	const expected = await format(generated.stdout.toString(), {
		...(await resolveConfig(file)),
		filepath: file
	});
	expect(await Bun.file(file).text(), 'src/lib/types/api.ts is stale; run `bun run gen:api`').toBe(
		expected
	);
});
