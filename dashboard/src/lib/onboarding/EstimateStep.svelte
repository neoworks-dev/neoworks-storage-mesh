<script lang="ts">
	/**
	 * Step two: what the node would likely earn. Read only: the size typed
	 * here is only a question to the coordinator's prices, and the space is
	 * chosen for real in the last step, which starts from this size.
	 */
	import { getOnboardingEstimate, type OnboardingEstimate, type OnboardingStatus } from '../api.ts';
	import { describeFailure } from '../failure.ts';
	import {
		formatBitsPerSecond,
		formatBytes,
		formatClass,
		formatEuros,
		formatPricePerTb
	} from '../format.ts';
	import SpaceInput from './SpaceInput.svelte';

	/**
	 * How long the size has to stay put before it is sent. Typing "1500" would
	 * otherwise ask for 1, 15, 150 and 1500, and each asks the coordinator for
	 * its prices.
	 */
	const ESTIMATE_DELAY_MS = 300;

	let {
		status,
		bytes = $bindable(null),
		oncontinue
	}: { status: OnboardingStatus; bytes: number | null; oncontinue: () => void } = $props();

	let estimate = $state<OnboardingEstimate | null>(null);
	let loading = $state(false);
	let errorMessage = $state<string | null>(null);

	let upload = $derived(status.speed_test?.upload_bits_per_second ?? null);

	// Asks again whenever the size changes. Answers come back in any order, so
	// an answer for a size that was typed over since is dropped.
	$effect(() => {
		const capacityBytes = bytes;
		if (capacityBytes === null) {
			loading = false;
			return;
		}
		let superseded = false;
		loading = true;
		const timer = setTimeout(async () => {
			try {
				const answer = await getOnboardingEstimate(capacityBytes);
				if (superseded) {
					return;
				}
				estimate = answer;
				errorMessage = null;
			} catch (caught) {
				if (superseded) {
					return;
				}
				errorMessage = describeFailure(caught).message;
			}
			loading = false;
		}, ESTIMATE_DELAY_MS);
		return () => {
			superseded = true;
			clearTimeout(timer);
		};
	});
</script>

<section class="card" aria-labelledby="estimate-heading">
	<h2 id="estimate-heading">What your node could earn</h2>
	<p>
		{#if upload !== null}
			Your upload of <strong>{formatBitsPerSecond(upload)}</strong> passed.
		{:else}
			Your speed test passed.
		{/if}
		Try different amounts of space to see what the coordinator would pay for them. Nothing is chosen
		yet.
	</p>

	<label>
		Space to try
		<SpaceInput bind:bytes />
	</label>

	{#if bytes === null}
		<p class="muted">Enter an amount of space above zero.</p>
	{/if}

	{#if errorMessage !== null}
		<p class="notice error" role="alert">{errorMessage}</p>
	{/if}

	{#if estimate !== null}
		<div class="estimate" class:stale={loading} aria-live="polite">
			{#if estimate.class === null}
				<p class="notice warning">{estimate.assumptions}</p>
			{:else}
				<div class="card-grid">
					<div class="figure">
						<span class="label">Likely price class</span>
						<span class="value">{formatClass(estimate.class)}</span>
						{#if estimate.tokens_per_tb_month !== null}
							<span class="small muted">{formatPricePerTb(estimate.tokens_per_tb_month)}</span>
						{/if}
					</div>
					<div class="figure">
						<span class="label">
							Per month{estimate.offered_bytes === null
								? ''
								: `, if ${formatBytes(estimate.offered_bytes)} fills up`}
						</span>
						<span class="value">
							{estimate.estimated_microtokens_per_month_if_full === null
								? 'No estimate'
								: formatEuros(estimate.estimated_microtokens_per_month_if_full)}
						</span>
					</div>
				</div>
				<p class="small">{estimate.assumptions}</p>
			{/if}
			<p class="small muted">{estimate.note}</p>
		</div>
	{:else if loading}
		<p class="muted" role="status">Asking the coordinator for its prices…</p>
	{/if}

	<button type="button" onclick={oncontinue}>Continue to your account</button>
</section>

<style>
	.estimate {
		display: flex;
		flex-direction: column;
		gap: 0.75rem;
	}

	/* The old answer stays while a new one is on its way, but fades. */
	.estimate.stale {
		opacity: 0.55;
	}
</style>
