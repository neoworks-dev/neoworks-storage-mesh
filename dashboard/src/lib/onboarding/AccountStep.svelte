<script lang="ts">
	/**
	 * Step three: sign in with the NeoWorks account the node's earnings go to.
	 * The node opens the account with the password, links itself to it and
	 * keeps the account's key, not the password.
	 */
	import { Button, Card } from '@neoworks-dev/ui';

	import {
		ApiError,
		getSession,
		goToLogin,
		signInToAccount,
		type OnboardingStatus
	} from '../api.ts';
	import { describeFailure } from '../failure.ts';
	import TextField from '../TextField.svelte';

	let { onstatus }: { onstatus: (status: OnboardingStatus) => void } = $props();

	let email = $state('');
	let password = $state('');
	let busy = $state(false);
	let errorMessage = $state<string | null>(null);

	/**
	 * Whether this browser is still signed in to the dashboard. The node
	 * answers `401` both for a wrong email or password and, as for every
	 * other route, for an ended session, and asking `/api/session` tells them
	 * apart. A node that restarted forgot its sessions.
	 */
	async function sessionEnded(): Promise<boolean> {
		try {
			const session = await getSession();
			return !session.signed_in;
		} catch {
			// The node cannot be asked, so the wrong password is the better guess.
			return false;
		}
	}

	async function signIn(event: SubmitEvent) {
		event.preventDefault();
		errorMessage = null;
		busy = true;
		try {
			onstatus(await signInToAccount({ email: email.trim(), password }));
		} catch (caught) {
			if (caught instanceof ApiError && caught.status === 401 && (await sessionEnded())) {
				await goToLogin();
				return;
			}
			errorMessage = describeFailure(caught).message;
		} finally {
			// The password is only for this request, so it is gone from the page
			// whether it worked or not. The email stays to save typing it again.
			password = '';
			busy = false;
		}
	}
</script>

<Card surface="elevated" padding="lg">
	<form onsubmit={signIn} class="flex flex-col gap-5">
		<div class="flex flex-col gap-1">
			<h2 class="text-xl font-semibold text-default">Link your NeoWorks account</h2>
			<p class="text-sm text-muted">Earnings go to this account.</p>
		</div>

		<TextField
			label="Email"
			type="email"
			bind:value={email}
			autocomplete="username"
			required
		/>
		<TextField
			label="Password"
			type="password"
			bind:value={password}
			autocomplete="current-password"
			required
		/>

		{#if errorMessage !== null}
			<p class="text-sm text-red" role="alert">{errorMessage}</p>
		{/if}

		<Button type="submit" variant="primary" full disabled={busy}>
			{busy ? 'Linking…' : 'Link account'}
		</Button>
	</form>
</Card>
