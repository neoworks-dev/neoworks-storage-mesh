<script lang="ts">
	/** What the node earned: held until the month ends, released, and spendable. */
	import { Card, IconCircle, ListRow } from '@neoworks-dev/ui';
	import UserIcon from 'phosphor-svelte/lib/UserIcon';

	import { resolve } from '$app/paths';
	import type { TokenEarnings } from '../api.ts';
	import { formatEuros, formatTokens } from '../format.ts';
	import Figure from '../status/Figure.svelte';

	let { earnings }: { earnings: TokenEarnings } = $props();

	// Earned in all is what is still held plus what was released.
	let earnedInAll = $derived(earnings.held_microtokens + earnings.released_microtokens);
</script>

<Card surface="elevated" padding="lg">
	<div class="flex flex-col gap-5">
		<Figure
			size="lg"
			value={formatEuros(earnedInAll)}
			label="Earned"
			detail={formatTokens(earnedInAll)}
		/>

		<div class="grid grid-cols-3 gap-3">
			<Figure
				value={formatEuros(earnings.held_microtokens)}
				label="Held"
				detail={formatTokens(earnings.held_microtokens)}
			/>
			<Figure
				value={formatEuros(earnings.released_microtokens)}
				label="Released"
				detail={formatTokens(earnings.released_microtokens)}
			/>
			<Figure
				value={formatEuros(earnings.spendable_microtokens)}
				label="Spendable"
				detail={formatTokens(earnings.spendable_microtokens)}
			/>
		</div>

		{#if earnings.operator_email === null}
			<ListRow
				title="Link an account"
				subtitle="Released tokens wait until you do"
				href={resolve('/(app)/onboarding')}
				chevron
			>
				{#snippet leading()}
					<IconCircle icon={UserIcon} tone="amber" size="sm" />
				{/snippet}
			</ListRow>
		{:else}
			<ListRow title={earnings.operator_email} subtitle="Paid to">
				{#snippet leading()}
					<IconCircle icon={UserIcon} size="sm" />
				{/snippet}
			</ListRow>
		{/if}
	</div>
</Card>
