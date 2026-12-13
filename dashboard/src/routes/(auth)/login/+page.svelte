<script lang="ts">
	import { Button } from '@neoworks-dev/ui';

	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { logIn } from '#lib/api.ts';
	import Countdown from '#lib/Countdown.svelte';
	import { describeFailure } from '#lib/failure.ts';
	import TextField from '#lib/TextField.svelte';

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

<h1 class="text-xl font-semibold text-default">Sign in</h1>

<form onsubmit={submit} class="flex flex-col gap-4">
	<TextField
		label="Password"
		type="password"
		bind:value={password}
		autocomplete="current-password"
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
		{busy ? 'Signing in…' : 'Sign in'}
	</Button>
</form>
