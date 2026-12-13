import { redirect } from '@sveltejs/kit';

import { resolve } from '$app/paths';

import type { LayoutLoad } from './$types';

/** Every page in the app needs a session, so anyone without one goes to setup or login. */
export const load: LayoutLoad = async ({ parent }) => {
	const { session } = await parent();
	if (!session.setup_done) {
		redirect(307, resolve('/(auth)/setup'));
	}
	if (!session.signed_in) {
		redirect(307, resolve('/(auth)/login'));
	}
};
