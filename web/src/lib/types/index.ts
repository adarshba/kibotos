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
export type RepoUpdateRequest = Schemas['RepoUpdateRequest'];
export type ErrorBody = Schemas['ErrorBody'];

export type Meta = Schemas['Meta'];
export type Repo = Schemas['Repo'];
export type RepoDetail = Omit<Schemas['RepoDetail'], 'merge_checks'> & {
	merge_checks: MergeChecks;
};
export type Refs = Schemas['Refs'];
export type EntryKind = Schemas['EntryKind'];

export type Person = Schemas['Person'];
export type CommitSummary = Schemas['CommitSummary'];
export type ListedCommit = Schemas['ListedCommit'];
export type CommitPage = Schemas['CommitPage'];
export type Divergence = Schemas['Divergence'];
export type Tag = Schemas['Tag'];
export type TagPage = Schemas['TagPage'];

export type IssueState = Schemas['IssueState'];
export type MilestoneState = Schemas['MilestoneState'];
export type LabelChip = Schemas['LabelChip'];
export type IssueSummary = Schemas['IssueSummary'];
export type IssuePage = Schemas['IssuePage'];
export type Label = Schemas['Label'];
export type Milestone = Schemas['Milestone'];
export type Member = Schemas['Member'];
export type Profile = Schemas['Profile'];
export type IssueRequest = Schemas['IssueRequest'];
export type IssueUpdateRequest = Schemas['IssueUpdateRequest'];
export type CommentRequest = Schemas['CommentRequest'];
export type LabelRequest = Schemas['LabelRequest'];
export type LabelUpdateRequest = Schemas['LabelUpdateRequest'];
export type MilestoneRequest = Schemas['MilestoneRequest'];
export type MilestoneUpdateRequest = Schemas['MilestoneUpdateRequest'];
export type MarkdownRequest = Schemas['MarkdownRequest'];
export type CollaboratorRequest = Schemas['CollaboratorRequest'];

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

export type Issue = Sanitised<Schemas['Issue']>;
export type Rendered = Sanitised<Schemas['Rendered']>;
type CommentItem = Sanitised<Extract<Schemas['TimelineItem'], { kind: 'comment' }>>;
export type TimelineItem = CommentItem | Exclude<Schemas['TimelineItem'], { kind: 'comment' }>;
export type Timeline = Omit<Schemas['Timeline'], 'items'> & { items: TimelineItem[] };

export type PullState = Schemas['PullState'];
export type ReviewState = Schemas['ReviewState'];
export type Strategy = Schemas['Strategy'];
export type Side = Schemas['Side'];
export type TaskState = Schemas['TaskState'];
export type MergeChecks = Required<Schemas['MergeChecks']>;
export type Reviewer = Schemas['Reviewer'];
export type PullSummary = Schemas['PullSummary'];
export type PullPage = Omit<Schemas['PullPage'], 'pulls'> & { pulls: PullSummary[] };
export type PullCommits = Schemas['PullCommits'];
export type Task = Schemas['Task'];
export type Event = Schemas['Event'];
export type EventItem = Schemas['EventItem'];
export type PullRequest = Schemas['PullRequest'];
export type PullUpdateRequest = Schemas['PullUpdateRequest'];
export type PullCommentRequest = Schemas['PullCommentRequest'];
export type TaskRequest = Schemas['TaskRequest'];
export type TaskUpdateRequest = Schemas['TaskUpdateRequest'];
export type ReviewRequest = Schemas['ReviewRequest'];
export type MergeRequest = Schemas['PullMergeRequest'];
export type Check = Schemas['MergeCheck'];
export type CheckKind = Schemas['CheckKind'];

export type Matcher = Schemas['Matcher'];
export type MatcherKind = Matcher['kind'];
export type MatcherPreview = Schemas['MatcherPreview'];
export type RestrictionKind = Schemas['RestrictionKind'];
export type Restriction = Schemas['Restriction'];
export type RestrictionRequest = Schemas['RestrictionRequest'];
export type RestrictionDraft = Pick<Restriction, 'matcher' | 'kind' | 'exempt'>;
export type RestrictionUpdateRequest = Schemas['RestrictionUpdateRequest'];
export type RestrictionOrder = Schemas['RestrictionOrder'];
export type ReviewerCondition = Schemas['ReviewerCondition'];
export type ReviewerConditionRequest = Schemas['ReviewerConditionRequest'];
export type ReviewerConditionUpdateRequest = Schemas['ReviewerConditionUpdateRequest'];
export type Branch = Schemas['ListedBranch'];
export type BranchPage = Omit<Schemas['BranchPage'], 'branches'> & { branches: Branch[] };

export type Anchor = Omit<Schemas['Anchor'], 'excerpt'> & { excerpt: SafeHtml[] };
export type PullComment = Omit<Schemas['PullComment'], 'html' | 'anchor' | 'replies' | 'tasks'> & {
	html: SafeHtml;
	anchor: Anchor | null;
	replies: PullComment[];
	tasks: Task[];
};
export type Pull = Sanitised<Schemas['Pull']>;
export type MergedPull = Sanitised<Schemas['MergedPull']>;
export type Compare = Omit<Schemas['Compare'], 'diff'> & { diff: Diff };
export type ActivityItem = (PullComment & { kind: 'comment' }) | (EventItem & { kind: 'event' });
export type Activity = Omit<Schemas['Activity'], 'items'> & { items: ActivityItem[] };

type Threaded = 'anchor' | 'tasks' | 'replies' | 'external_author';

export type Note = Omit<PullComment, Threaded> & Partial<Pick<PullComment, Threaded>>;

export type NoteActions = {
	edit: (id: number, body: string) => Promise<unknown>;
	remove: (id: number) => Promise<unknown>;
	reply?: (parent: number, body: string) => Promise<unknown>;
	addTask?: (comment: number, body: string) => Promise<unknown>;
	setTask?: (task: number, change: TaskUpdateRequest) => Promise<unknown>;
	removeTask?: (task: number) => Promise<unknown>;
};

export type PipelineStatus = Schemas['PipelineStatus'];
export type JobStatus = Schemas['JobStatus'];
export type Trigger = Schemas['Trigger'];
export type Badge = Schemas['Badge'];
export type ConfigError = Schemas['ConfigError'];
export type PipelineSummary = Schemas['PipelineSummary'];
export type Pipeline = Schemas['Pipeline'];
export type PipelinePage = Schemas['PipelinePage'];
export type RunRequest = Schemas['RunRequest'];
export type Job = Schemas['Job'];
export type LogChunk = Schemas['LogChunk'];
export type LogPage = Schemas['LogPage'];
export type Runner = Schemas['Runner'];
export type RunnerRequest = Schemas['RunnerRequest'];
export type CreatedRunner = Schemas['CreatedRunner'];

export type OwnerKind = Schemas['OwnerKind'];
export type Owner = Schemas['Owner'];
export type Org = Schemas['Org'];
export type OrgRequest = Schemas['OrgRequest'];
export type OrgUpdateRequest = Schemas['OrgUpdateRequest'];
export type Membership = Schemas['UserOrg'];
export type RoleRequest = Schemas['RoleRequest'];
export type TeamRole = Schemas['TeamRole'];
export type Team = Schemas['Team'];
export type TeamMember = Schemas['TeamMember'];
export type TeamGrant = Schemas['TeamGrant'];
export type TeamDetail = Schemas['TeamDetail'];
export type TeamRequest = Schemas['TeamRequest'];
export type TeamUpdateRequest = Schemas['TeamUpdateRequest'];
export type GrantRequest = Schemas['GrantRequest'];
export type RepoRequest = Schemas['RepoRequest'];
export type TransferRequest = Schemas['TransferRequest'];

export type HookEvent = Schemas['HookEvent'];
export type DeliveryStatus = Schemas['DeliveryStatus'];
export type DeliverySummary = Schemas['DeliverySummary'];
export type Delivery = Schemas['Delivery'];
export type DeliveryPage = Schemas['DeliveryPage'];
export type Webhook = Schemas['Webhook'];
export type WebhookRequest = Schemas['WebhookRequest'];
export type WebhookUpdateRequest = Schemas['WebhookUpdateRequest'];
export type CreatedWebhook = Schemas['CreatedWebhook'];
export type DeployKey = Schemas['DeployKey'];
export type DeployKeyRequest = Schemas['DeployKeyRequest'];

export type ImportStatus = Schemas['ImportStatus'];
export type ImportVia = Schemas['ImportVia'];
export type ImportJob = Schemas['ImportJob'];
export type ImportPage = Schemas['ImportPage'];
export type ImportRequest = Schemas['ImportRequest'];
export type ImportItemKind = Schemas['ItemKind'];
export type ImportItemStatus = Schemas['ItemStatus'];
export type ImportItemTarget = Schemas['ItemTarget'];
export type ImportItem = Schemas['ImportItem'];
export type ImportDetail = Schemas['ImportDetail'];

export type SearchType = Schemas['SearchType'];
export type Segment = Schemas['Segment'];
export type Hit = Schemas['Hit'];
export type SearchResults = Schemas['SearchResults'];

export type Line = { side: Side; line: number };

export type PullQuery = {
	state: PullState | 'all';
	author?: string;
	reviewer?: string;
	page: number;
};

export type PipelineQuery = { ref?: string; page: number };

export type ImportQuery = { status?: ImportItemStatus; page: number };

export type SearchQuery = { q: string; type: SearchType; repo?: string; page: number };

export type IssueFilter = 'label' | 'assignee' | 'author' | 'milestone';

export type IssueQuery = Partial<Record<IssueFilter, string>> & {
	state: IssueState | 'all';
	q?: string;
	page: number;
};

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

export type HttpMethod = 'get' | 'put' | 'post' | 'delete' | 'options' | 'head' | 'patch' | 'trace';

export type Schema = {
	$ref?: string;
	type?: string | string[];
	format?: string;
	description?: string;
	enum?: unknown[];
	properties?: Record<string, Schema>;
	required?: string[];
	additionalProperties?: boolean | Schema;
	items?: Schema;
	oneOf?: Schema[];
	anyOf?: Schema[];
	allOf?: Schema[];
};

export type Parameter = {
	name: string;
	in: string;
	description?: string;
	required?: boolean;
	schema?: Schema;
};

export type Content = Record<string, { schema?: Schema }>;

export type Operation = {
	tags?: string[];
	summary?: string;
	description?: string;
	operationId?: string;
	deprecated?: boolean;
	parameters?: Parameter[];
	requestBody?: { description?: string; required?: boolean; content?: Content };
	responses?: Record<string, { description?: string; content?: Content }>;
	security?: Record<string, string[]>[];
};

export type SecurityScheme = {
	type: string;
	scheme?: string;
	bearerFormat?: string;
	in?: string;
	name?: string;
};

export type OpenApiDocument = {
	openapi: string;
	info: { title: string; version: string; description?: string };
	paths: Record<string, Partial<Record<HttpMethod, Operation>>>;
	components?: {
		schemas?: Record<string, Schema>;
		securitySchemes?: Record<string, SecurityScheme>;
	};
};

export type Endpoint = { method: HttpMethod; path: string; operation: Operation };

export type PullChange = 'pushed' | 'merged' | 'declined';
