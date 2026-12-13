import { redirect } from '@sveltejs/kit';

import { resolve } from '$app/paths';

import type { LayoutLoad } from './$types';

/** Someone who is signed in has no use for setup or login. */
export const load: LayoutLoad = async ({ parent }) => {
	const { session } = await parent();
	if (session.signed_in) {
		redirect(307, resolve('/(app)'));
	}
};
