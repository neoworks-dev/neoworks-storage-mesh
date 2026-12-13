/**
 * What a page shows when a request fails: the words, and for a `429` the
 * moment the node will take the next attempt.
 */

import { ApiError } from './api';

/** A failed request, ready to show. */
export interface Failure {
	message: string;
	/** When to try again, in milliseconds since 1970, or `null` when the node did not say. */
	waitUntil: number | null;
}

/** Turns whatever a request threw into something to show. */
export function describeFailure(caught: unknown): Failure {
	if (!(caught instanceof ApiError)) {
		console.error(caught);
		return { message: 'Something unexpected went wrong. The browser console has details.', waitUntil: null };
	}
	let waitUntil = null;
	if (caught.status === 429 && caught.retryAfterSeconds !== null) {
		waitUntil = Date.now() + caught.retryAfterSeconds * 1000;
	}
	return { message: caught.message, waitUntil };
}
