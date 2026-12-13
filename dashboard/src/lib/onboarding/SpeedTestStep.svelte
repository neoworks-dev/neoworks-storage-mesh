<script lang="ts">
	/**
	 * Step one: measure the node's connection against its coordinator. Below
	 * the minimum upload speed the wizard stops here, says why, and offers the
	 * test again.
	 */
	import { runSpeedTest, type OnboardingStatus } from '../api.ts';
	import Countdown from '../Countdown.svelte';
	import { describeFailure } from '../failure.ts';
	import { formatBitsPerSecond, formatDateTime, formatWait } from '../format.ts';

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

<section class="card" aria-labelledby="speed-test-heading">
	<h2 id="speed-test-heading">Measure your connection</h2>
	<p>
		The network stores pieces of other people's files on your node and sends them back when they
		are read, so what matters is how fast your node can <strong>upload</strong>. Your node and its
		coordinator send each other a few megabytes and time it. Only the speed is looked at, not what
		else your connection is used for.
	</p>
	<p>
		To go on, your upload has to reach
		<strong>{formatBitsPerSecond(status.minimum_upload_bits_per_second)}</strong>. Download is
		measured too, but only to show you.
	</p>

	{#if lastTest !== null && !running}
		<div class="result" class:failed={!lastTest.passed}>
			<div class="card-grid">
				<div class="figure">
					<span class="label">Upload</span>
					<span class="value">
						{lastTest.upload_bits_per_second === null
							? 'Not measured'
							: formatBitsPerSecond(lastTest.upload_bits_per_second)}
					</span>
				</div>
				<div class="figure">
					<span class="label">Download</span>
					<span class="value">
						{lastTest.download_bits_per_second === null
							? 'Not measured'
							: formatBitsPerSecond(lastTest.download_bits_per_second)}
					</span>
				</div>
			</div>
			<p class="small muted">Measured {formatDateTime(lastTest.measured_at)}.</p>
			{#if !lastTest.passed}
				<p class="notice warning" role="status">{lastTest.message}</p>
			{/if}
		</div>
	{/if}

	{#if running}
		<div class="waiting" role="status">
			<div class="bar indeterminate"><div class="bar-fill"></div></div>
			<p>
				Measuring… {formatWait(secondsRunning)} so far. This takes up to two minutes. Keep this
				page open until it is done.
			</p>
		</div>
	{/if}

	{#if waitUntil !== null}
		<p class="notice warning" role="alert">
			{errorMessage}<br />
			You can measure again in
			<Countdown until={waitUntil} ondone={() => (waitUntil = null)} />.
		</p>
	{:else if errorMessage !== null}
		<p class="notice error" role="alert">{errorMessage}</p>
	{/if}

	<button type="button" onclick={measure} disabled={running || waitUntil !== null}>
		{#if running}
			Measuring…
		{:else if lastTest === null}
			Run the speed test
		{:else}
			Run it again
		{/if}
	</button>
</section>

<style>
	.result {
		display: flex;
		flex-direction: column;
		gap: 0.5rem;
		padding: 1rem;
		border: 1px solid var(--border);
		border-radius: 0.5rem;
	}

	.result.failed {
		border-color: var(--warning);
	}

	.waiting {
		display: flex;
		flex-direction: column;
		gap: 0.5rem;
	}
</style>
