import type { Repo, SafeHtml, User } from '#lib/types';

const authored = (markup: string) => markup as SafeHtml;

export const viewer: User = { username: 'mira', name: 'Mira Okafor' };

export const repos: readonly Repo[] = [
	{
		owner: 'kibotos',
		name: 'kibotos',
		description: 'The forge itself: server, git hosting, code review and CI in one Rust binary.',
		visibility: 'public',
		defaultBranch: 'main',
		updatedAt: '2026-12-01T09:12:00Z',
		counts: { commits: 1_284, branches: 14, issues: 37, pulls: 6 },
		lastCommit: {
			id: '9f3c2a71be04d5e8c61f0a2b7d93e4c5a8f1b602',
			summary: 'Reject pushes that rewrite protected branches',
			author: 'Mira Okafor',
			committedAt: '2026-12-01T09:12:00Z'
		},
		readme: authored(`<h1>kibotos</h1>
<p>A self-hosted git forge. One Rust binary, one database, real git on disk.</p>
<h2>Run it</h2>
<pre><code>kibotos migrate
kibotos serve --bind 0.0.0.0:3000</code></pre>
<h2>What works</h2>
<ul>
<li>Clone and push over HTTP with a personal access token</li>
<li>Branch permissions enforced by a <code>pre-receive</code> hook</li>
<li>Pull requests with required approvals and green CI</li>
</ul>
<p>Read <a href="https://github.com/adarshba/kibotos">the plan</a> before sending a patch.</p>`)
	},
	{
		owner: 'platform',
		name: 'billing-api',
		description: 'Invoices, payment retries and the ledger export.',
		visibility: 'private',
		defaultBranch: 'main',
		updatedAt: '2026-11-29T16:40:00Z',
		counts: { commits: 8_912, branches: 63, issues: 112, pulls: 19 },
		lastCommit: {
			id: '41d0be7a9c2e3f5816a7b4c0d9e2f1a3b5c7d8e9',
			summary: 'Retry declined cards after the bank cut-off',
			author: 'Tomás Ferreira',
			committedAt: '2026-11-29T16:40:00Z'
		},
		readme: authored(`<h1>billing-api</h1>
<p>Owns invoices and the nightly ledger export.</p>
<h2>Local setup</h2>
<pre><code>make db
make run</code></pre>`)
	},
	{
		owner: 'mira',
		name: 'dotfiles',
		description: 'Shell, editor and git config.',
		visibility: 'public',
		defaultBranch: 'trunk',
		updatedAt: '2026-10-14T08:05:00Z',
		counts: { commits: 214, branches: 2, issues: 0, pulls: 0 },
		lastCommit: {
			id: 'c7e1f9a0b3d24e6f8a1c5b7d9e0f2a4c6b8d0e1f',
			summary: 'Sign commits with the SSH key',
			author: 'Mira Okafor',
			committedAt: '2026-10-14T08:05:00Z'
		},
		readme: authored(`<h1>dotfiles</h1>
<p>Run <code>./install</code> to link everything into your home directory.</p>`)
	}
];
