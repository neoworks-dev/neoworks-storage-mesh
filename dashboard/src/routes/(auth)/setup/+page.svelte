<script lang="ts">
	import { Button } from '@neoworks-dev/ui';

	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { MAX_PASSWORD_BYTES, MIN_PASSWORD_CHARS, setUp } from '#lib/api.ts';
	import Countdown from '#lib/Countdown.svelte';
	import { describeFailure } from '#lib/failure.ts';
	import TextField from '#lib/TextField.svelte';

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
			return `Use at least ${MIN_PASSWORD_CHARS} characters.`;
		}
		if (new TextEncoder().encode(password).length > MAX_PASSWORD_BYTES) {
			return `Use at most ${MAX_PASSWORD_BYTES} bytes.`;
		}
		if (password !== passwordAgain) {
			return 'The passwords differ.';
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

<h1 class="text-xl font-semibold text-default">Set up your node</h1>

<form onsubmit={submit} class="flex flex-col gap-4">
	<TextField
		label="Setup code"
		supportingText="Printed in the node's log"
		bind:value={setupCode}
		autocomplete="off"
		autocapitalize="off"
		spellcheck="false"
		required
	/>
	<TextField
		label="New password"
		type="password"
		bind:value={password}
		autocomplete="new-password"
		required
	/>
	<TextField
		label="Repeat password"
		type="password"
		bind:value={passwordAgain}
		autocomplete="new-password"
		required
	/>

	{#if waitUntil !== null}
		<p class="text-sm text-amber" role="alert">
			Too many attempts. Try again in
			<Countdown until={waitUntil} ondone={() => (waitUntil = null)} />.
		</p>
	{:else if errorMessage !== null}
		<p class="text-sm text-red" role="alert">{errorMessage}</p>
	{/if}

	<Button type="submit" variant="primary" full disabled={busy || waitUntil !== null}>
		{busy ? 'Setting up…' : 'Set up'}
	</Button>
</form>
