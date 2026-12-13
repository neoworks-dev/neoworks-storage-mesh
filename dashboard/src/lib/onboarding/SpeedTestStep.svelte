<script lang="ts">
	/**
	 * Step one: measure the node's connection against its coordinator. Below
	 * the minimum upload speed the wizard stops here, says why, and offers the
	 * test again.
	 */
	import { Button, Card, LoadingSpinner } from '@neoworks-dev/ui';

	import { runSpeedTest, type OnboardingStatus } from '../api.ts';
	import Countdown from '../Countdown.svelte';
	import { describeFailure } from '../failure.ts';
	import Figure from '../Figure.svelte';
	import { formatBitsPerSecond, formatWait } from '../format.ts';

	let {
		status,
		onstatus
	}: { status: OnboardingStatus; onstatus: (status: OnboardingStatus) => void } = $props();

	let running = $state(false);
	let secondsRunning = $state(0);
	let errorMessage = $state<string | null>(null);
	let waitUntil = $state<number | null>(null);

	let lastTest = $derived(status.speed_test);

	// The test moves 8 MB each way and the node may need a minute or two, so
	// the page counts the time it has waited instead of looking frozen.
	$effect(() => {
		if (!running) {
			return;
		}
		secondsRunning = 0;
		const timer = setInterval(() => (secondsRunning += 1), 1000);
		return () => clearInterval(timer);
	});

	async function measure() {
		running = true;
		errorMessage = null;
		waitUntil = null;
		try {
			onstatus(await runSpeedTest());
		} catch (caught) {
			// A 429 gives the wait to count down; a 409 or 502 comes with its
			// reason in words, which is all the person needs.
			const failure = describeFailure(caught);
			errorMessage = failure.message;
			waitUntil = failure.waitUntil;
		} finally {
			running = false;
		}
	}
</script>

<Card variant="elevated" padding="lg">
	<div class="flex flex-col gap-5">
		<h2 class="text-title">Test your connection</h2>

		{#if running}
			<div class="flex flex-col gap-1">
				<div class="flex items-center gap-3 text-body-small">
					<LoadingSpinner size={20} label="Measuring" />
					<span>Measuring… {formatWait(secondsRunning)}</span>
				</div>
				<p class="text-caption text-muted">Keep this page open.</p>
			</div>
		{:else if lastTest !== null}
			<div class="grid grid-cols-2 gap-4">
				<Figure
					label="Upload"
					value={lastTest.upload_bits_per_second === null
						? 'Not measured'
						: formatBitsPerSecond(lastTest.upload_bits_per_second)}
					detail={lastTest.passed
						? undefined
						: `Needs ${formatBitsPerSecond(status.minimum_upload_bits_per_second)}`}
					tone={lastTest.passed ? 'default' : 'danger'}
				/>
				<Figure
					label="Download"
					value={lastTest.download_bits_per_second === null
						? 'Not measured'
						: formatBitsPerSecond(lastTest.download_bits_per_second)}
				/>
			</div>
			{#if !lastTest.passed}
				<p class="text-body-small text-warning" role="status">{lastTest.message}</p>
			{/if}
		{:else}
			<Figure
				label="Upload needed"
				value={formatBitsPerSecond(status.minimum_upload_bits_per_second)}
			/>
		{/if}

		{#if waitUntil !== null}
			<p class="text-body-small text-warning" role="alert">
				Try again in
				<Countdown until={waitUntil} ondone={() => (waitUntil = null)} />.
			</p>
		{:else if errorMessage !== null}
			<p class="text-body-small text-danger" role="alert">{errorMessage}</p>
		{/if}

		<Button variant="primary" full onclick={measure} disabled={running || waitUntil !== null}>
			{#if running}
				Measuring…
			{:else if lastTest === null}
				Run speed test
			{:else}
				Run again
			{/if}
		</Button>
	</div>
</Card>
