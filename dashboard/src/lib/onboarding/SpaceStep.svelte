<script lang="ts">
	/**
	 * Step four: choose how much space to offer. It starts from the size the
	 * estimate step tried, which the page passes in as `bytes`.
	 */
	import { chooseSpace, type OnboardingStatus } from '../api.ts';
	import { describeFailure } from '../failure.ts';
	import { formatBytes } from '../format.ts';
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
			errorMessage = 'Enter how much space to offer, more than zero.';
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

<section class="card" aria-labelledby="space-heading">
	<h2 id="space-heading">Choose your space</h2>
	<p>
		Choose how much disk space your node offers to the network. It is the most the node will fill
		with other people's encrypted pieces, and you can change it later on the Overview page.
	</p>

	<form onsubmit={save}>
		<label>
			Space to offer
			<SpaceInput bind:bytes />
			{#if bytes !== null}
				<span class="hint">{formatBytes(bytes)} of disk space on the machine the node runs on.</span>
			{/if}
		</label>

		{#if errorMessage !== null}
			<p class="notice error" role="alert">{errorMessage}</p>
		{/if}

		<button type="submit" disabled={saving}>{saving ? 'Saving…' : 'Offer this space'}</button>
	</form>
</section>
