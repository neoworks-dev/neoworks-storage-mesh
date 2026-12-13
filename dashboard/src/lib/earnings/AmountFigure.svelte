<script lang="ts">
	/** An amount of microtokens as euros first and tokens beneath, with a line on what it is. */
	import { formatEuros, formatTokens } from '../format.ts';

	let {
		label,
		microtokens,
		description
	}: { label: string; microtokens: number; description: string } = $props();
</script>

<div class="card figure">
	<span class="label">{label}</span>
	<span class="value">{formatEuros(microtokens)}</span>
	<span class="tokens">{formatTokens(microtokens)}</span>
	<p class="muted small">{description}</p>
</div>

<style>
	.tokens {
		font-variant-numeric: tabular-nums;
		font-weight: 500;
	}

	p {
		margin-top: 0.4rem;
	}
</style>
