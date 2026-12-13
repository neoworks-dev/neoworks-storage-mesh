<script lang="ts">
	/**
	 * Step four: choose how much space to offer. It starts from the size the
	 * estimate step tried, which the page passes in as `bytes`.
	 */
	import { Button, Card } from '@neoworks-dev/ui';

	import { chooseSpace, type OnboardingStatus } from '../api.ts';
	import { describeFailure } from '../failure.ts';
	import SpaceInput from './SpaceInput.svelte';

	let {
		bytes = $bindable(null),
		onstatus
	}: { bytes: number | null; onstatus: (status: OnboardingStatus) => void } = $props();

	let saving = $state(false);
	let errorMessage = $state<string | null>(null);

	async function save(event: SubmitEvent) {
		event.preventDefault();
		errorMessage = null;
		if (bytes === null) {
			errorMessage = 'Enter more than zero.';
			return;
		}

		saving = true;
		try {
			// The node refuses with 409 and says why when pieces already take
			// more than this, so the form does not repeat that check.
			onstatus(await chooseSpace({ capacity_bytes: bytes }));
		} catch (caught) {
			errorMessage = describeFailure(caught).message;
		} finally {
			saving = false;
		}
	}
</script>

<Card surface="elevated" padding="lg">
	<form onsubmit={save} class="flex flex-col gap-5">
		<h2 class="text-xl font-semibold text-default">Choose your space</h2>

		<SpaceInput bind:bytes label="Space to offer" />

		{#if errorMessage !== null}
			<p class="text-sm text-red" role="alert">{errorMessage}</p>
		{/if}

		<Button type="submit" variant="primary" full disabled={saving}>
			{saving ? 'Saving…' : 'Offer space'}
		</Button>
	</form>
</Card>
