<script lang="ts">
	/**
	 * Step two: what the node would likely earn. Read only: the size typed
	 * here is only a question to the coordinator's prices, and the space is
	 * chosen for real in the last step, which starts from this size.
	 */
	import { Button, Card, LoadingSpinner } from '@neoworks-dev/ui';

	import { getOnboardingEstimate, type OnboardingEstimate } from '../api.ts';
	import { describeFailure } from '../failure.ts';
	import { formatClass, formatEuros, formatPricePerTb } from '../format.ts';
	import Figure from './Figure.svelte';
	import SpaceInput from './SpaceInput.svelte';

	/**
	 * How long the size has to stay put before it is sent. Typing "1500" would
	 * otherwise ask for 1, 15, 150 and 1500, and each asks the coordinator for
	 * its prices.
	 */
	const ESTIMATE_DELAY_MS = 300;

	let {
		bytes = $bindable(null),
		oncontinue
	}: { bytes: number | null; oncontinue: () => void } = $props();

	let estimate = $state<OnboardingEstimate | null>(null);
	let loading = $state(false);
	let errorMessage = $state<string | null>(null);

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

<Card variant="elevated" padding="lg">
	<div class="flex flex-col gap-5">
		<h2 class="text-title">What you could earn</h2>

		<SpaceInput bind:bytes label="Space" />

		{#if bytes === null}
			<p class="text-body-small text-muted">Enter more than zero.</p>
		{/if}

		{#if errorMessage !== null}
			<p class="text-body-small text-danger" role="alert">{errorMessage}</p>
		{/if}

		{#if estimate !== null}
			<!-- The old answer stays while a new one is on its way, but fades. -->
			<div
				class="flex flex-col gap-4 transition-opacity duration-200 {loading ? 'opacity-50' : ''}"
				aria-live="polite"
			>
				{#if estimate.class === null}
					<p class="text-body-small text-warning">{estimate.assumptions}</p>
				{:else}
					<div class="grid grid-cols-2 gap-4">
						<Figure
							label="Price class"
							value={formatClass(estimate.class)}
							detail={estimate.tokens_per_tb_month === null
								? undefined
								: formatPricePerTb(estimate.tokens_per_tb_month)}
						/>
						<Figure
							label="Per month if full"
							value={estimate.estimated_microtokens_per_month_if_full === null
								? 'No estimate'
								: formatEuros(estimate.estimated_microtokens_per_month_if_full)}
						/>
					</div>
				{/if}
				<details class="text-body-small text-muted">
					<summary class="cursor-pointer">Details</summary>
					<div class="mt-2 flex flex-col gap-2 text-caption">
						{#if estimate.class !== null}
							<p>{estimate.assumptions}</p>
						{/if}
						<p>{estimate.note}</p>
					</div>
				</details>
			</div>
		{:else if loading}
			<div class="flex justify-center">
				<LoadingSpinner size={20} label="Asking for prices" />
			</div>
		{/if}

		<Button variant="primary" full onclick={oncontinue}>Continue</Button>
	</div>
</Card>
