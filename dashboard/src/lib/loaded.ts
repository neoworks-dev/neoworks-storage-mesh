/**
 * What a section of a page knows about the answer it asked the node for, so a
 * page with two independent requests can show each section by itself.
 */

import { ApiError } from './api.ts';
import { describeFailure } from './failure.ts';

/** The answer to one request, as far as the page has it. */
export type Loaded<T> =
	| { kind: 'loading' }
	| { kind: 'ready'; value: T }
	/**
	 * The node answered that it cannot say right now, and why. This is a normal
	 * state, such as a node without a coordinator, and is shown calmly.
	 */
	| { kind: 'unavailable'; message: string }
	/** The request failed in a way the operator did not expect. */
	| { kind: 'failed'; message: string };

/**
 * The statuses with which the node says "not now" rather than "something broke":
 * `409` when it has no coordinator to ask, and `502` when the coordinator
 * cannot be reached or refuses.
 */
const UNAVAILABLE_STATUSES = [409, 502];

/** Waits for a request and turns its answer or its failure into a `Loaded`. */
export async function settle<T>(request: Promise<T>): Promise<Loaded<T>> {
	try {
		return { kind: 'ready', value: await request };
	} catch (caught) {
		const { message } = describeFailure(caught);
		if (caught instanceof ApiError && UNAVAILABLE_STATUSES.includes(caught.status)) {
			return { kind: 'unavailable', message };
		}
		return { kind: 'failed', message };
	}
}
