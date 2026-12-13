import { redirect } from '@sveltejs/kit';

import { resolve } from '$app/paths';

import type { PageLoad } from './$types';

/** The setup code works once, so a node with a password goes to login instead. */
export const load: PageLoad = async ({ parent }) => {
	const { session } = await parent();
	if (session.setup_done) {
		redirect(307, resolve('/(auth)/login'));
	}
};
