<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { MAX_PASSWORD_BYTES, MIN_PASSWORD_CHARS, setUp } from '#lib/api.ts';
	import Countdown from '#lib/Countdown.svelte';
	import { describeFailure } from '#lib/failure.ts';

	let setupCode = $state('');
	let password = $state('');
	let passwordAgain = $state('');
	let busy = $state(false);
	let errorMessage = $state<string | null>(null);
	let waitUntil = $state<number | null>(null);

	/** What is wrong with the password before the node sees it, or `null`. */
	function passwordProblem(): string | null {
		// The node counts characters, not bytes, so count code points too.
		if ([...password].length < MIN_PASSWORD_CHARS) {
			return `The password needs at least ${MIN_PASSWORD_CHARS} characters.`;
		}
		if (new TextEncoder().encode(password).length > MAX_PASSWORD_BYTES) {
			return `The password can be at most ${MAX_PASSWORD_BYTES} bytes long.`;
		}
		if (password !== passwordAgain) {
			return 'The two passwords differ.';
		}
		return null;
	}

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		errorMessage = passwordProblem();
		if (errorMessage !== null) {
			return;
		}

		busy = true;
		try {
			await setUp({ setup_code: setupCode.trim(), password });
			await goto(resolve('/(app)'), { invalidateAll: true });
		} catch (caught) {
			const failure = describeFailure(caught);
			errorMessage = failure.message;
			waitUntil = failure.waitUntil;
		} finally {
			busy = false;
		}
	}
</script>

<svelte:head>
	<title>Set up · Node dashboard</title>
</svelte:head>

<div class="card">
	<h1>Set up your node</h1>
	<p class="muted">
		The node printed a one-time setup code in its log when it first started, and kept it in
		<code>dashboard_setup_code</code> in its data directory. Enter it here and choose a password for
		this dashboard.
	</p>

	<form onsubmit={submit}>
		<label>
			Setup code
			<input
				type="text"
				bind:value={setupCode}
				autocomplete="off"
				autocapitalize="off"
				spellcheck="false"
				required
			/>
		</label>

		<label>
			New password
			<input type="password" bind:value={password} autocomplete="new-password" required />
			<span class="hint">At least {MIN_PASSWORD_CHARS} characters.</span>
		</label>

		<label>
			New password again
			<input type="password" bind:value={passwordAgain} autocomplete="new-password" required />
		</label>

		{#if waitUntil !== null}
			<p class="notice warning" role="alert">
				Too many wrong attempts. You can try again in
				<Countdown until={waitUntil} ondone={() => (waitUntil = null)} />.
			</p>
		{:else if errorMessage !== null}
			<p class="notice error" role="alert">{errorMessage}</p>
		{/if}

		<button type="submit" disabled={busy || waitUntil !== null}>
			{busy ? 'Setting up…' : 'Set password'}
		</button>
	</form>
</div>
