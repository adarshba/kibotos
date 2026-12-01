import type { components } from './api.ts';

type Schemas = components['schemas'];

export type Visibility = Schemas['Visibility'];
export type Role = Schemas['Role'];
export type Scope = Schemas['Scope'];
export type Meta = Schemas['Meta'];
export type User = Schemas['User'];
export type Token = Schemas['Token'];
export type CreatedToken = Schemas['CreatedToken'];
export type SshKey = Schemas['SshKey'];
export type Repo = Schemas['Repo'];
export type RepoDetail = Schemas['RepoDetail'];
export type SignupRequest = Schemas['SignupRequest'];
export type LoginRequest = Schemas['LoginRequest'];
export type ProfileRequest = Schemas['ProfileRequest'];
export type PasswordRequest = Schemas['PasswordRequest'];
export type TokenRequest = Schemas['TokenRequest'];
export type KeyRequest = Schemas['KeyRequest'];
export type RepoRequest = Schemas['RepoRequest'];
export type RepoUpdateRequest = Schemas['RepoUpdateRequest'];
export type ErrorBody = Schemas['ErrorBody'];

export type Health = 'checking' | 'up' | 'down';

export type Remote = 'https' | 'ssh';

export type Copy = 'idle' | 'copied' | 'failed';

export type Method = 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE';

export type Failure = {
	message: string;
	field?: string;
};

export type FormState = {
	readonly failure?: Failure;
	claim: (field: string) => () => void;
};

export type FieldProps = {
	id: string;
	name: string;
	'aria-invalid': boolean | undefined;
	'aria-describedby': string | undefined;
};
