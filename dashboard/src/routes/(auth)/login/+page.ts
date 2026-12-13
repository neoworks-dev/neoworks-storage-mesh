import { redirect } from '@sveltejs/kit';

import { resolve } from '$app/paths';

import type { PageLoad } from './$types';

/** A node without a password has nothing to sign in to, so it goes to setup. */
export const load: PageLoad = async ({ parent }) => {
	const { session } = await parent();
	if (!session.setup_done) {
		redirect(307, resolve('/(auth)/setup'));
	}
};
