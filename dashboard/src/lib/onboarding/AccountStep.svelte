<script lang="ts">
	/**
	 * Step three: sign in with the NeoWorks account the node's earnings go to.
	 * The node opens the account with the password, links itself to it and
	 * keeps the account's key, not the password.
	 */
	import {
		ApiError,
		getSession,
		goToLogin,
		signInToAccount,
		type OnboardingStatus
	} from '../api.ts';
	import { describeFailure } from '../failure.ts';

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

<section class="card" aria-labelledby="account-heading">
	<h2 id="account-heading">Link your NeoWorks account</h2>
	<p>
		Sign in with the email and password of your NeoWorks account. This links the node to the
		account, so the tokens it earns are credited there.
	</p>
	<p class="muted small">
		Your node opens the account with your password once, to check it is yours. The password is not
		kept. The node stores the account's key in its data directory, readable only by the node, so
		that this dashboard can show how your account's files are doing. The node only reads the
		account: it does not save files, renew them or spend tokens.
	</p>

	<form onsubmit={signIn}>
		<label>
			Email
			<input type="email" bind:value={email} autocomplete="username" required />
		</label>

		<label>
			Password
			<input type="password" bind:value={password} autocomplete="current-password" required />
			<span class="hint">The password of your NeoWorks account, not of this dashboard.</span>
		</label>

		{#if errorMessage !== null}
			<p class="notice error" role="alert">{errorMessage}</p>
		{/if}
		{#if busy}
			<p class="muted" role="status">Signing in. This can take a few seconds.</p>
		{/if}

		<button type="submit" disabled={busy}>{busy ? 'Signing in…' : 'Sign in and link the node'}</button>
	</form>
</section>
