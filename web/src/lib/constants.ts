import { createContext } from 'svelte';
import type { Failure, FormState, Role, Scope } from '#lib/types';

export const SSH_PORT = 2222;

export const SOURCE_URL = 'https://github.com/adarshba/kibotos';

export const PAGE_SIZE = 50;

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
	repo_exists: { message: 'You already have a repository with that name.', field: 'name' },
	forbidden: { message: 'You don’t have permission to do that.' },
	csrf_required: { message: 'The request was blocked. Reload the page and try again.' }
};

export const [formState, setFormState] = createContext<FormState>();
