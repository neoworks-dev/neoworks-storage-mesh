<script lang="ts">
	/** What the node earned: held until the month ends, released, and spendable. */
	import { resolve } from '$app/paths';

	import type { TokenEarnings } from '../api.ts';
	import { formatEuros, formatTokens } from '../format.ts';
	import AmountFigure from './AmountFigure.svelte';

	let { earnings }: { earnings: TokenEarnings } = $props();

	// Earned in all is what is still held plus what was released.
	let earnedInAll = $derived(earnings.held_microtokens + earnings.released_microtokens);
</script>

<section class="earned" aria-labelledby="earned-heading">
	<h2 id="earned-heading">Earned</h2>

	<p>
		In all your node has earned <strong>{formatEuros(earnedInAll)}</strong>
		({formatTokens(earnedInAll)}). A token is worth 0.1 euro cents, so 1,000 tokens are one euro.
	</p>

	<div class="card-grid">
		<AmountFigure
			label="Held"
			microtokens={earnings.held_microtokens}
			description="Paid by users, and released to your node bit by bit until the month ends, as long as it stays up and passes audits."
		/>
		<AmountFigure
			label="Released"
			microtokens={earnings.released_microtokens}
			description="Released to your node, whether it is credited to your account yet or not."
		/>
		<AmountFigure
			label="Spendable"
			microtokens={earnings.spendable_microtokens}
			description="The part credited to your account, which you can spend on storage. Your account shows what is left after spending."
		/>
	</div>

	<div class="card destination">
		{#if earnings.operator_email === null}
			<p>
				The coordinator has no account on record for this node, so released tokens wait there.
				<a href={resolve('/(app)/onboarding')}>Link your account in Onboarding</a>.
			</p>
		{:else}
			<p>
				Earnings go to the NeoWorks account <strong>{earnings.operator_email}</strong>.
			</p>
		{/if}
	</div>
</section>

<style>
	.earned {
		display: flex;
		flex-direction: column;
		gap: var(--gap);
	}

	strong {
		overflow-wrap: anywhere;
	}
</style>
