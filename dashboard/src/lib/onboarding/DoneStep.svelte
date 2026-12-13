<script lang="ts">
	/** The last screen: what was set up, and where to go from here. */
	import { resolve } from '$app/paths';

	import type { OnboardingStatus } from '../api.ts';
	import { formatBitsPerSecond, formatBytes } from '../format.ts';

	let { status }: { status: OnboardingStatus } = $props();

	let speedTest = $derived(status.speed_test);
</script>

<section class="card" aria-labelledby="done-heading">
	<h2 id="done-heading">Your node is set up</h2>
	<p>It is offering space to the network, and what it earns goes to your NeoWorks account.</p>

	<dl>
		<div>
			<dt>Connection</dt>
			<dd>
				{#if speedTest?.upload_bits_per_second != null}
					{formatBitsPerSecond(speedTest.upload_bits_per_second)} up{#if speedTest.download_bits_per_second != null},
						{formatBitsPerSecond(speedTest.download_bits_per_second)} down{/if}
				{:else}
					Not measured
				{/if}
			</dd>
		</div>
		<div>
			<dt>Account</dt>
			<dd>{status.account_email ?? 'Linked'}</dd>
		</div>
		<div>
			<dt>Space offered</dt>
			<dd>{status.offered_bytes === null ? 'Not set' : formatBytes(status.offered_bytes)}</dd>
		</div>
	</dl>

	<p class="muted small">
		A new node starts earning once users store pieces on it, so the first earnings can take a
		while to show.
	</p>

	<div class="links">
		<a class="button" href={resolve('/(app)')}>Go to the Overview</a>
		<a class="button secondary" href={resolve('/(app)/earnings')}>See earnings</a>
	</div>
</section>

<style>
	dl {
		margin: 0;
		display: flex;
		flex-direction: column;
		gap: 0.5rem;
	}

	dl div {
		display: flex;
		flex-wrap: wrap;
		justify-content: space-between;
		gap: 0.25rem 1rem;
		padding-bottom: 0.5rem;
		border-bottom: 1px solid var(--border);
	}

	dt {
		color: var(--muted);
	}

	dd {
		margin: 0;
		font-weight: 500;
		overflow-wrap: anywhere;
	}

	.links {
		display: flex;
		flex-wrap: wrap;
		gap: 0.5rem;
	}

	/* The links look like the buttons they sit beside. */
	a.button.secondary {
		background: transparent;
		color: var(--text);
		border-color: var(--border);
	}
</style>
