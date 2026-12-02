<script lang="ts">
	import SchemaBody from '#lib/components/SchemaBody.svelte';
	import SchemaType from '#lib/components/SchemaType.svelte';
	import { endpointsByTag } from '#lib/format.ts';
	import type { Operation, SecurityScheme } from '#lib/types';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const spec = $derived(data.spec);
	const tags = $derived(endpointsByTag(spec));
	const schemes = $derived(Object.entries(spec.components?.securitySchemes ?? {}));
	const schemas = $derived(
		Object.entries(spec.components?.schemas ?? {}).sort(([a], [b]) => a.localeCompare(b))
	);

	const methodTone: Record<string, string> = {
		get: 'text-ok',
		post: 'text-code-function',
		put: 'text-code-type',
		patch: 'text-code-constant',
		delete: 'text-danger'
	};

	const auth = ({ security }: Operation) =>
		security
			?.map((requirement) => Object.keys(requirement).join(' and ') || 'none')
			.join(', or ') ?? 'none';

	const describe = (scheme: SecurityScheme) =>
		scheme.type === 'http'
			? `HTTP ${scheme.scheme ?? ''}${scheme.bearerFormat ? `, token starts ${scheme.bearerFormat}` : ''}`
			: scheme.type === 'apiKey'
				? `${scheme.in ?? ''} ${scheme.name ?? ''}`
				: scheme.type;
</script>

<svelte:head>
	<title>API reference – kibotos</title>
</svelte:head>

<div class="mx-auto max-w-5xl px-4 py-8 sm:px-6">
	<header class="mb-8">
		<h1 class="text-3xl font-bold">API reference</h1>
		<p class="mt-1 text-muted">
			{spec.info.title}
			{spec.info.version} · OpenAPI {spec.openapi} ·
			<a href="/api/v1/openapi.json" rel="external" class="text-ink underline underline-offset-2">
				openapi.json
			</a>
		</p>
		{#if spec.info.description}
			<p class="mt-2">{spec.info.description}</p>
		{/if}
		<p class="mt-2">
			Every path below is under this server. Calls other than GET and HEAD need the
			<code class="rounded bg-band px-1 font-mono text-sm">X-Kibotos-Csrf</code> header unless they carry
			a bearer token.
		</p>
	</header>

	{#if schemes.length}
		<section aria-labelledby="auth-heading" class="mb-8">
			<h2 id="auth-heading" class="mb-3 text-xl font-semibold">Authentication</h2>
			<dl class="grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-1 text-sm">
				{#each schemes as [name, scheme] (name)}
					<dt class="font-mono font-semibold">{name}</dt>
					<dd>{describe(scheme)}</dd>
				{/each}
			</dl>
		</section>
	{/if}

	<nav aria-label="Tags" class="mb-8">
		<ul class="flex flex-wrap gap-2">
			{#each tags as { tag } (tag)}
				<li>
					<a href="#tag-{tag}" class="badge inline-block py-0.5 text-sm hover:text-ink">{tag}</a>
				</li>
			{/each}
		</ul>
	</nav>

	{#each tags as { tag, endpoints } (tag)}
		<section aria-labelledby="tag-{tag}" class="mb-8">
			<h2 id="tag-{tag}" class="mb-3 text-xl font-semibold">{tag}</h2>
			<ul class="divide-y divide-line rounded-md border border-line bg-surface">
				{#each endpoints as { method, path, operation } (`${method} ${path}`)}
					<li>
						<details>
							<summary
								class="flex cursor-pointer flex-wrap items-baseline gap-x-3 gap-y-1 px-4 py-2.5 hover:bg-band"
							>
								<span
									class={[
										'w-14 shrink-0 font-mono text-sm font-bold uppercase',
										methodTone[method]
									]}
								>
									{method}
								</span>
								<span class="min-w-0 font-mono text-sm break-all">{path}</span>
								{#if operation.operationId}
									<span class="ml-auto font-mono text-xs text-muted">{operation.operationId}</span>
								{/if}
								{#if operation.deprecated}
									<span class="badge">Deprecated</span>
								{/if}
							</summary>
							<div class="flex flex-col gap-4 border-t border-line px-4 py-4 text-sm">
								{#if operation.summary}
									<p class="font-semibold">{operation.summary}</p>
								{/if}
								{#if operation.description}
									<p class="whitespace-pre-line">{operation.description}</p>
								{/if}
								<p><span class="text-muted">Auth:</span> {auth(operation)}</p>

								{#if operation.parameters?.length}
									<div>
										<h3 class="mb-1 font-sans font-semibold">Parameters</h3>
										<div class="overflow-x-auto">
											<table class="w-full text-left">
												<thead class="text-muted">
													<tr>
														<th scope="col" class="py-1 pr-4 font-semibold">Name</th>
														<th scope="col" class="py-1 pr-4 font-semibold">In</th>
														<th scope="col" class="py-1 pr-4 font-semibold">Type</th>
														<th scope="col" class="py-1 font-semibold">Notes</th>
													</tr>
												</thead>
												<tbody class="divide-y divide-line align-top">
													{#each operation.parameters as parameter (`${parameter.in}:${parameter.name}`)}
														<tr>
															<td class="py-1.5 pr-4 font-mono whitespace-nowrap">
																{parameter.name}{#if parameter.required}<span
																		class="text-danger"
																		title="Required"
																	>
																		*
																	</span><span class="sr-only"> (required)</span>{/if}
															</td>
															<td class="py-1.5 pr-4">{parameter.in}</td>
															<td class="py-1.5 pr-4 font-mono">
																{#if parameter.schema}<SchemaType schema={parameter.schema} />{/if}
															</td>
															<td class="py-1.5">{parameter.description ?? ''}</td>
														</tr>
													{/each}
												</tbody>
											</table>
										</div>
									</div>
								{/if}

								{#if operation.requestBody?.content}
									<div>
										<h3 class="mb-1 font-sans font-semibold">Request body</h3>
										{#each Object.entries(operation.requestBody.content) as [type, media] (type)}
											<p>
												<span class="text-muted">{type}</span>
												{#if media.schema}
													<span class="font-mono"><SchemaType schema={media.schema} /></span>
												{/if}
											</p>
											{#if media.schema && !media.schema.$ref}
												<SchemaBody schema={media.schema} />
											{/if}
										{/each}
									</div>
								{/if}

								{#if operation.responses}
									<div>
										<h3 class="mb-1 font-sans font-semibold">Responses</h3>
										<dl class="grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-1">
											{#each Object.entries(operation.responses) as [status, response] (status)}
												<dt class="font-mono font-semibold">{status}</dt>
												<dd class="min-w-0">
													{response.description ?? ''}
													{#each Object.values(response.content ?? {}) as media, index (index)}
														{#if media.schema}
															<span class="font-mono">
																· <SchemaType schema={media.schema} />
															</span>
														{/if}
													{/each}
												</dd>
											{/each}
										</dl>
									</div>
								{/if}
							</div>
						</details>
					</li>
				{/each}
			</ul>
		</section>
	{/each}

	<section aria-labelledby="schemas-heading">
		<h2 id="schemas-heading" class="mb-3 text-xl font-semibold">Schemas</h2>
		<ul class="divide-y divide-line rounded-md border border-line bg-surface">
			{#each schemas as [name, schema] (name)}
				<li>
					<details id="schema-{name}" class="scroll-mt-4">
						<summary class="cursor-pointer px-4 py-2.5 font-mono text-sm hover:bg-band">
							{name}
						</summary>
						<div class="border-t border-line px-4 py-4 text-sm">
							<SchemaBody {schema} />
						</div>
					</details>
				</li>
			{/each}
		</ul>
	</section>
</div>
