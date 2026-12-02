import { createContext } from 'svelte';
import type {
	CollaboratorRequest,
	DeliveryStatus,
	Failure,
	FormState,
	HookEvent,
	HttpMethod,
	ImportItemKind,
	ImportItemStatus,
	ImportStatus,
	JobStatus,
	MatcherKind,
	PullState,
	ReviewState,
	RestrictionKind,
	Role,
	Scope,
	SearchType,
	Strategy,
	Trigger
} from '#lib/types';

export const SOURCE_URL = 'https://github.com/adarshba/kibotos';

export const PAGE_SIZE = 50;

export const ISSUE_SEARCH_LIMIT = 200;

export const LABEL_COLORS = [
	'#b5452f',
	'#2b746e',
	'#c4841d',
	'#1f5fa8',
	'#8a3b74',
	'#5b3fa6',
	'#56677a'
] as const;

export const COLLABORATOR_ROLES = [
	{ role: 'reporter', label: 'Reporter', hint: 'Reads the code, opens issues and comments.' },
	{ role: 'developer', label: 'Developer', hint: 'Also pushes and triages issues.' },
	{ role: 'maintainer', label: 'Maintainer', hint: 'Also manages settings and collaborators.' }
] as const satisfies readonly { role: CollaboratorRequest['role']; label: string; hint: string }[];

export const ORG_ROLES = [
	{
		role: 'reporter',
		label: 'Reporter',
		hint: 'Reads every repository in the organization, opens issues and comments.'
	},
	{ role: 'developer', label: 'Developer', hint: 'Also pushes to every repository.' },
	{
		role: 'maintainer',
		label: 'Maintainer',
		hint: 'Also creates repositories and manages their settings.'
	},
	{ role: 'owner', label: 'Owner', hint: 'Also manages members, teams and the organization.' }
] as const satisfies readonly { role: Role; label: string; hint: string }[];

export const ROLES = [
	'reporter',
	'developer',
	'maintainer',
	'owner'
] as const satisfies readonly Role[];

export const SCOPES = [
	{ scope: 'repo:read', label: 'Read repositories', admin: false },
	{ scope: 'repo:write', label: 'Read and write repositories', admin: false },
	{ scope: 'admin', label: 'Site administration', admin: true }
] as const satisfies readonly { scope: Scope; label: string; admin: boolean }[];

export const TOKEN_LIFETIMES = [
	{ days: 30, label: '30 days' },
	{ days: 90, label: '90 days' },
	{ days: 365, label: '1 year' },
	{ days: 0, label: 'Never' }
] as const;

export const PULL_STATES = [
	{ state: 'open', label: 'Open' },
	{ state: 'merged', label: 'Merged' },
	{ state: 'declined', label: 'Declined' }
] as const satisfies readonly { state: PullState; label: string }[];

export const REVIEW_STATES = {
	pending: 'Not reviewed yet',
	approved: 'Approved',
	needs_work: 'Needs work'
} as const satisfies Record<ReviewState, string>;

export const STRATEGIES = [
	{ strategy: 'merge', label: 'Merge commit', hint: 'Keeps every commit and adds a merge commit.' },
	{ strategy: 'squash', label: 'Squash', hint: 'Combines every commit into one.' },
	{
		strategy: 'fast_forward',
		label: 'Fast-forward',
		hint: 'Moves the target to the source without a new commit.'
	}
] as const satisfies readonly { strategy: Strategy; label: string; hint: string }[];

export const MAX_REQUIRED_APPROVALS = 5;

export const MATCHER_KINDS = [
	{ kind: 'branch', label: 'Branch name', hint: 'Exactly one branch, such as main.' },
	{
		kind: 'pattern',
		label: 'Pattern',
		hint: '* and ? match within one path segment, ** across segments; a trailing / covers everything under it. Patterns match tags too.'
	},
	{ kind: 'any', label: 'Any branch', hint: 'Every branch, now and in the future.' }
] as const satisfies readonly { kind: MatcherKind; label: string; hint: string }[];

export const MATCHER_LIMIT = 255;

export const RESTRICTIONS = [
	{
		kind: 'read_only',
		label: 'Prevent all changes',
		hint: 'No pushes, new branches or deletions, and pull requests into it can’t be merged.'
	},
	{
		kind: 'no_deletes',
		label: 'Prevent deletion',
		hint: 'It can’t be deleted by a push or after a merge.'
	},
	{
		kind: 'fast_forward_only',
		label: 'Prevent rewriting history',
		hint: 'Force pushes that drop commits are refused.'
	},
	{
		kind: 'pull_request_only',
		label: 'Prevent changes without a pull request',
		hint: 'Changes land only by merging a pull request.'
	}
] as const satisfies readonly { kind: RestrictionKind; label: string; hint: string }[];

export const MAX_DEFAULT_REVIEWERS = 20;

export const JOB_STATES = {
	pending: { label: 'Pending', tone: 'idle', finished: false },
	queued: { label: 'Queued', tone: 'idle', finished: false },
	running: { label: 'Running', tone: 'busy', finished: false },
	succeeded: { label: 'Succeeded', tone: 'ok', finished: true },
	failed: { label: 'Failed', tone: 'bad', finished: true },
	canceled: { label: 'Canceled', tone: 'off', finished: true },
	skipped: { label: 'Skipped', tone: 'off', finished: true }
} as const satisfies Record<
	JobStatus,
	{ label: string; tone: 'idle' | 'busy' | 'ok' | 'bad' | 'off'; finished: boolean }
>;

export const TRIGGERS = {
	push: 'Push',
	pull_request: 'Pull request',
	manual: 'Manual'
} as const satisfies Record<Trigger, string>;

export const WEBHOOK_EVENTS = [
	{ event: 'push', label: 'Pushes', hint: 'Branches and tags pushed, created or deleted.' },
	{
		event: 'pull_request',
		label: 'Pull requests',
		hint: 'Opened, updated, merged, declined or reopened.'
	},
	{ event: 'issue', label: 'Issues', hint: 'Opened, closed or reopened.' },
	{ event: 'comment', label: 'Comments', hint: 'On issues and pull requests.' },
	{ event: 'pipeline', label: 'Pipelines', hint: 'A pipeline finished.' }
] as const satisfies readonly { event: HookEvent; label: string; hint: string }[];

export const DELIVERY_STATES = {
	pending: { label: 'Pending', tone: 'idle' },
	delivering: { label: 'Delivering', tone: 'busy' },
	succeeded: { label: 'Succeeded', tone: 'ok' },
	failed: { label: 'Failed', tone: 'bad' }
} as const satisfies Record<
	DeliveryStatus,
	{ label: string; tone: 'idle' | 'busy' | 'ok' | 'bad' }
>;

export const WEBHOOK_SECRET = { min: 16, max: 256 } as const;

export const SEARCH_TYPES = [
	{ type: 'repos', label: 'Repositories' },
	{ type: 'issues', label: 'Issues' },
	{ type: 'pulls', label: 'Pull requests' },
	{ type: 'code', label: 'Code' }
] as const satisfies readonly { type: SearchType; label: string }[];

export const SEARCH_LIMIT = 256;

export const HTTP_METHODS = [
	'get',
	'post',
	'put',
	'patch',
	'delete',
	'head',
	'options',
	'trace'
] as const satisfies readonly HttpMethod[];

export const PULL_WATCH_MS = 15_000;

export const LOG_PAGE = 1000;

export const PIPELINE_POLL_MS = 2000;

export const IMPORT_POLL_MS = 2000;

export const IMPORT_STATES = {
	running: { label: 'Running', tone: 'busy' },
	succeeded: { label: 'Succeeded', tone: 'ok' },
	failed: { label: 'Failed', tone: 'bad' },
	canceled: { label: 'Canceled', tone: 'off' },
	interrupted: { label: 'Interrupted', tone: 'bad' },
	pending: { label: 'Pending', tone: 'idle' },
	imported: { label: 'Imported', tone: 'ok' },
	updated: { label: 'Updated', tone: 'ok' },
	unchanged: { label: 'Unchanged', tone: 'off' },
	skipped: { label: 'Skipped', tone: 'warn' }
} as const satisfies Record<
	ImportStatus | ImportItemStatus,
	{ label: string; tone: 'idle' | 'busy' | 'ok' | 'bad' | 'off' | 'warn' }
>;

export const IMPORT_ITEM_STATES = [
	'pending',
	'imported',
	'updated',
	'unchanged',
	'skipped',
	'failed'
] as const satisfies readonly ImportItemStatus[];

export const IMPORT_ITEM_KINDS = {
	project: 'Project',
	repo: 'Repository',
	git: 'Git history',
	merge_checks: 'Merge checks',
	permissions: 'Permissions',
	branch_permissions: 'Branch permissions',
	default_reviewers: 'Default reviewers',
	pull: 'Pull request'
} as const satisfies Record<ImportItemKind, string>;

export const IMPORT_COUNTS = [
	['comments', 'comment'],
	['tasks', 'task'],
	['reviews', 'review'],
	['events', 'event']
] as const;

export const ERRORS: Readonly<Partial<Record<string, Failure>>> = {
	bad_credentials: { message: 'That username or password is wrong.' },
	signup_closed: { message: 'Sign-up is closed. Ask an administrator to create your account.' },
	username_taken: { message: 'That username is taken.', field: 'username' },
	email_taken: { message: 'That email is already in use.', field: 'email' },
	token_name_taken: { message: 'You already have a token with that name.', field: 'name' },
	key_taken: { message: 'That key is already in use.', field: 'key' },
	invalid_key: {
		message: 'That doesn’t look like an SSH public key. Paste the contents of your .pub file.',
		field: 'key'
	},
	weak_key: {
		message: 'That key type is too weak. Use ed25519, ECDSA or RSA with 2048 bits or more.',
		field: 'key'
	},
	label_taken: { message: 'This repository already has a label with that name.', field: 'name' },
	milestone_taken: {
		message: 'This repository already has a milestone with that title.',
		field: 'title'
	},
	repo_exists: { message: 'You already have a repository with that name.', field: 'name' },
	restriction_exists: { message: 'That branch already has this restriction.' },
	pull_exists: {
		message: 'An open pull request already merges this source into that target.'
	},
	unknown_ref: { message: 'One of those branches doesn’t exist any more.' },
	not_open: { message: 'This pull request isn’t open any more.' },
	not_declined: { message: 'Only a declined pull request can be reopened.' },
	head_moved: {
		message: 'New commits arrived while you were reviewing. Check them, then merge again.'
	},
	checks_failed: { message: 'A merge check no longer passes. Review the checks and try again.' },
	conflicted: {
		message: 'The source conflicts with the target. Resolve the conflicts and push again.'
	},
	not_fast_forward: {
		message:
			'Fast-forward isn’t possible: the target has commits the source lacks. Merge or squash instead.'
	},
	target_moved: { message: 'The target branch moved during the merge. Try again.' },
	comment_in_use: {
		message: 'This comment has replies or tasks, so it can’t be deleted.'
	},
	finished: { message: 'This pipeline has already finished.' },
	not_finished: { message: 'A pipeline can be retried once it has finished.' },
	runner_exists: { message: 'There is already a runner with that name.', field: 'name' },
	name_taken: {
		message: 'That name is taken by a user or an organization.',
		field: 'name'
	},
	last_owner: {
		message: 'An organization needs at least one owner. Make someone else an owner first.'
	},
	team_exists: { message: 'This organization already has a team with that name.', field: 'name' },
	webhook_disabled: { message: 'This webhook is turned off. Turn it on to send deliveries.' },
	import_running: {
		message: 'An import of this project from that server is already running. Open it below.'
	},
	not_running: { message: 'This import has already stopped.' },
	bitbucket_unreachable: {
		message: 'kibotos can’t reach Bitbucket at that address. Check the URL and try again.',
		field: 'url'
	},
	forbidden: { message: 'You don’t have permission to do that.' },
	csrf_required: { message: 'The request was blocked. Reload the page and try again.' }
};

export const [formState, setFormState] = createContext<FormState>();
