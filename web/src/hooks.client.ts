import type { HandleClientError } from '@sveltejs/kit/hooks';
import { ApiError } from '#lib/api.ts';

export const handleError: HandleClientError = ({ error }) =>
	error instanceof ApiError ? { status: error.status || 503, message: error.message } : undefined;
