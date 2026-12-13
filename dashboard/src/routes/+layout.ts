import { error } from '@sveltejs/kit';

import { ApiError, getSession } from '#lib/api.ts';

import type { LayoutLoad } from './$types';

// The node serves one `index.html` for every path, so the pages are drawn in
// the browser and nothing is rendered ahead of time.
export const ssr = false;
export const prerender = false;

/** Asks the node who this browser is, for every page below to build on. */
export const load: LayoutLoad = async () => {
	try {
		return { session: await getSession() };
	} catch (caught) {
		if (caught instanceof ApiError) {
			error(caught.status === 0 ? 503 : caught.status, caught.message);
		}
		throw caught;
	}
};
