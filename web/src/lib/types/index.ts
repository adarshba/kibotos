import type { components } from './api.ts';

type Schemas = components['schemas'];

export type Visibility = Schemas['Visibility'];
export type Role = Schemas['Role'];
export type Scope = Schemas['Scope'];
export type User = Schemas['User'];
export type Token = Schemas['Token'];
export type CreatedToken = Schemas['CreatedToken'];
export type SshKey = Schemas['SshKey'];
export type SignupRequest = Schemas['SignupRequest'];
export type LoginRequest = Schemas['LoginRequest'];
export type ProfileRequest = Schemas['ProfileRequest'];
export type PasswordRequest = Schemas['PasswordRequest'];
export type TokenRequest = Schemas['TokenRequest'];
export type KeyRequest = Schemas['KeyRequest'];
export type RepoRequest = Schemas['RepoRequest'];
export type RepoUpdateRequest = Schemas['RepoUpdateRequest'];
export type ErrorBody = Schemas['ErrorBody'];

export type Meta = Schemas['Meta'];
export type Repo = Schemas['Repo'];
export type RepoDetail = Schemas['RepoDetail'];
export type Refs = Schemas['Refs'];
export type EntryKind = Schemas['EntryKind'];

export type Person = Schemas['Person'];
export type CommitSummary = Schemas['CommitSummary'];
export type CommitPage = Schemas['CommitPage'];
export type Divergence = Schemas['Divergence'];
export type Branch = Schemas['Branch'];
export type BranchPage = Schemas['BranchPage'];
export type Tag = Schemas['Tag'];
export type TagPage = Schemas['TagPage'];

declare const trusted: unique symbol;

export type SafeHtml = string & { readonly [trusted]: true };

type Sanitised<T extends { html: string }> = Omit<T, 'html'> & { html: SafeHtml };

type BlobBody = Schemas['BlobBody'];

export type Readme = Sanitised<Schemas['Readme']>;
export type Tree = Omit<Extract<Schemas['Contents'], { kind: 'tree' }>, 'readme'> & {
	readme: Readme | null;
};
export type Blob = Omit<Extract<Schemas['Contents'], { kind: 'blob' }>, 'body'> & {
	body: Sanitised<Extract<BlobBody, { kind: 'text' }>> | Exclude<BlobBody, { kind: 'text' }>;
};
export type Contents = Tree | Blob;

type DiffLine = Sanitised<Schemas['DiffLine']>;
type Hunk = Omit<Schemas['Hunk'], 'lines'> & { lines: DiffLine[] };
type TextPatch = Omit<Extract<Schemas['Patch'], { kind: 'text' }>, 'hunks'> & { hunks: Hunk[] };

export type Patch = TextPatch | Exclude<Schemas['Patch'], { kind: 'text' }>;
export type FileDiff = Omit<Schemas['FileDiff'], 'patch'> & { patch: Patch };
export type Diff = Omit<Schemas['Diff'], 'files'> & { files: FileDiff[] };
export type CommitDetail = Omit<Schemas['CommitDetail'], 'diff'> & { diff: Diff };

export type Health = 'checking' | 'up' | 'down';

export type Remote = 'http' | 'ssh';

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
