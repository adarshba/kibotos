<script lang="ts">
	import SchemaBody from '#lib/components/SchemaBody.svelte';
	import SchemaType from '#lib/components/SchemaType.svelte';
	import type { Schema } from '#lib/types';

	let { schema }: { schema: Schema } = $props();

	const properties = $derived(Object.entries(schema.properties ?? {}));
	const variants = $derived(schema.oneOf ?? schema.anyOf ?? schema.allOf);
</script>

<div class="flex min-w-0 flex-col gap-2">
	{#if schema.description}
		<p class="text-muted">{schema.description}</p>
	{/if}
	{#if properties.length}
		<div class="overflow-x-auto">
			<table class="w-full text-left text-sm">
				<thead class="text-muted">
					<tr>
						<th scope="col" class="py-1 pr-4 font-semibold">Field</th>
						<th scope="col" class="py-1 pr-4 font-semibold">Type</th>
						<th scope="col" class="py-1 font-semibold">Notes</th>
					</tr>
				</thead>
				<tbody class="divide-y divide-line align-top">
					{#each properties as [name, property] (name)}
						<tr>
							<td class="py-1.5 pr-4 font-mono whitespace-nowrap">
								{name}{#if schema.required?.includes(name)}<span
										class="text-danger"
										title="Required"
									>
										*
									</span><span class="sr-only"> (required)</span>{/if}
							</td>
							<td class="py-1.5 pr-4 font-mono"><SchemaType schema={property} /></td>
							<td class="py-1.5">{property.description ?? ''}</td>
						</tr>
					{/each}
				</tbody>
			</table>
		</div>
	{:else if variants?.some((variant) => !variant.$ref)}
		<p class="text-sm text-muted">{schema.allOf ? 'All of' : 'One of'}</p>
		<ul class="flex flex-col gap-3 border-l-3 border-line pl-3">
			{#each variants as variant, index (index)}
				<li>
					{#if variant.$ref || !(variant.properties || variant.oneOf || variant.allOf)}
						<span class="font-mono text-sm"><SchemaType schema={variant} /></span>
					{:else}
						<SchemaBody schema={variant} />
					{/if}
				</li>
			{/each}
		</ul>
	{:else}
		<p class="font-mono text-sm"><SchemaType {schema} /></p>
	{/if}
</div>
