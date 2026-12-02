<script lang="ts">
	import SchemaType from '#lib/components/SchemaType.svelte';
	import { refName } from '#lib/format.ts';
	import type { Schema } from '#lib/types';

	let { schema }: { schema: Schema } = $props();

	const variants = $derived(schema.oneOf ?? schema.anyOf ?? schema.allOf);
	const types = $derived(
		Array.isArray(schema.type) ? schema.type : schema.type ? [schema.type] : []
	);

	const reveal = (name: string) => {
		const target = document.getElementById(`schema-${name}`);
		if (target instanceof HTMLDetailsElement) target.open = true;
	};
</script>

{#if schema.$ref}
	{@const name = refName(schema.$ref)}
	<a
		href="#schema-{name}"
		class="rounded-sm text-ink underline underline-offset-2"
		onclick={() => reveal(name)}
	>
		{name}
	</a>
{:else if variants}
	{#each variants as variant, index (index)}{#if index}<span class="px-1 text-muted">
				{schema.allOf ? '&' : '|'}
			</span>{/if}<SchemaType schema={variant} />{/each}
{:else if schema.enum}
	{schema.enum.map((value) => JSON.stringify(value)).join(' | ')}
{:else if types.length}
	{#each types as type, index (type)}{#if index}<span class="px-1 text-muted">
				|
			</span>{/if}{#if type === 'array' && schema.items}<SchemaType
				schema={schema.items}
			/>[]{:else if type === 'object' && schema.additionalProperties && typeof schema.additionalProperties === 'object'}map
			of <SchemaType
				schema={schema.additionalProperties}
			/>{:else}{type}{/if}{/each}{#if schema.format}<span class="pl-1 text-muted">
			({schema.format})
		</span>{/if}
{:else}
	any
{/if}
