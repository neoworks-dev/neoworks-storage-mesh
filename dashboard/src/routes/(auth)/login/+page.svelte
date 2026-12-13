<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { logIn } from '#lib/api.ts';
	import Countdown from '#lib/Countdown.svelte';
	import { describeFailure } from '#lib/failure.ts';

	let password = $state('');
	let busy = $state(false);
	let errorMessage = $state<string | null>(null);
	let waitUntil = $state<number | null>(null);

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		busy = true;
		errorMessage = null;
		try {
			await logIn({ password });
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
	<title>Sign in · Node dashboard</title>
</svelte:head>

<div class="card">
	<h1>Sign in</h1>
	<p class="muted">Enter the password you chose for this node's dashboard.</p>

	<form onsubmit={submit}>
		<label>
			Password
			<input type="password" bind:value={password} autocomplete="current-password" required />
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
			{busy ? 'Signing in…' : 'Sign in'}
		</button>
	</form>
</div>
