<script lang="ts">
	/** Overview: how much space the node offers and uses, and how to change it. */
	import { onMount } from 'svelte';

	import { resolve } from '$app/paths';
	import {
		getOnboarding,
		getSettings,
		getStatus,
		updateSettings,
		type NodeStatus,
		type OperatorSettings
	} from '#lib/api.ts';
	import { describeFailure } from '#lib/failure.ts';
	import {
		bytesFromUnit,
		formatBytes,
		formatCount,
		formatUptime,
		percentOf,
		splitIntoUnit
	} from '#lib/format.ts';

	/** A bar this full or fuller is shown in the warning colour. */
	const NEARLY_FULL_PERCENT = 90;

	let status = $state<NodeStatus | null>(null);
	let settings = $state<OperatorSettings | null>(null);
	let loadError = $state<string | null>(null);
	let setupUnfinished = $state(false);

	let amount = $state<number | null>(null);
	let unit = $state<'GB' | 'TB'>('GB');
	let saving = $state(false);
	let saveError = $state<string | null>(null);
	let saved = $state(false);

	let usedPercent = $derived(
		status?.offered_bytes == null ? 0 : percentOf(status.used_bytes, status.offered_bytes)
	);

	onMount(async () => {
		// The notice about setup is a nicety. If the node cannot answer it, the
		// Overview shows without it rather than failing.
		getOnboarding()
			.then((onboarding) => (setupUnfinished = onboarding.next_step !== null))
			.catch(() => {});

		try {
			[status, settings] = await Promise.all([getStatus(), getSettings()]);
		} catch (caught) {
			loadError = describeFailure(caught).message;
			return;
		}
		fillForm(settings.capacity_bytes);
	});

	/** Puts the space offered into the form, in the unit it reads best in. */
	function fillForm(capacityBytes: number | null) {
		if (capacityBytes === null) {
			amount = null;
			unit = 'GB';
			return;
		}
		({ amount, unit } = splitIntoUnit(capacityBytes));
	}

	async function save(event: SubmitEvent) {
		event.preventDefault();
		saved = false;
		saveError = null;
		if (amount === null || !(amount > 0)) {
			saveError = 'Enter how much space to offer, more than zero.';
			return;
		}

		saving = true;
		try {
			// The node refuses with 409 and says why when pieces already take
			// more than this, so the form does not repeat that check.
			settings = await updateSettings({ capacity_bytes: bytesFromUnit(amount, unit) });
			status = await getStatus();
			fillForm(settings.capacity_bytes);
			saved = true;
		} catch (caught) {
			saveError = describeFailure(caught).message;
		} finally {
			saving = false;
		}
	}
</script>

<svelte:head>
	<title>Overview · Node dashboard</title>
</svelte:head>

<div class="page">
	<div class="page-header">
		<h1>Overview</h1>
		<p class="muted">What your node stores and how long it has been up.</p>
	</div>

	{#if setupUnfinished}
		<p class="notice warning" role="status">
			This node is not fully set up yet.
			<a href={resolve('/(app)/onboarding')}>Finish setting it up</a>.
		</p>
	{/if}

	{#if loadError !== null}
		<p class="notice error" role="alert">{loadError}</p>
	{:else if status === null || settings === null}
		<p class="muted">Loading…</p>
	{:else}
		<section class="card" aria-labelledby="storage-heading">
			<h2 id="storage-heading">Storage</h2>

			{#if status.offered_bytes === null}
				<div class="figure">
					<span class="label">Used</span>
					<span class="value">{formatBytes(status.used_bytes)}</span>
				</div>
				<p class="notice warning">
					You have not chosen how much space this node offers. Set it below so the network knows
					how much it can store here.
				</p>
			{:else}
				<div class="figure">
					<span class="label">Offered</span>
					<span class="value">{formatBytes(status.offered_bytes)}</span>
				</div>
				<div
					class="bar"
					role="progressbar"
					aria-label="Space used"
					aria-valuemin="0"
					aria-valuemax="100"
					aria-valuenow={Math.round(usedPercent)}
				>
					<div
						class="bar-fill"
						class:nearly-full={usedPercent >= NEARLY_FULL_PERCENT}
						style:width="{usedPercent}%"
					></div>
				</div>
				<div class="bar-legend">
					<span>Used {formatBytes(status.used_bytes)} ({Math.round(usedPercent)}%)</span>
					<span>Free {formatBytes(status.free_bytes ?? 0)}</span>
				</div>
			{/if}
		</section>

		<div class="card-grid">
			<div class="card figure">
				<span class="label">Pieces held</span>
				<span class="value">{formatCount(status.pieces_held)}</span>
			</div>
			<div class="card figure">
				<span class="label">Uptime</span>
				<span class="value">{formatUptime(status.uptime_seconds)}</span>
			</div>
		</div>

		<section class="card" aria-labelledby="space-heading">
			<h2 id="space-heading">Space offered</h2>
			<p class="muted small">
				The space cannot go below the {formatBytes(settings.used_bytes)} that pieces take now; it
				can drop further once their leases end and the node deletes them. The node tells its
				coordinator about a change straight away.
			</p>

			<form onsubmit={save}>
				<label>
					Space to offer
					<span class="field-row">
						<input
							type="number"
							bind:value={amount}
							min="0"
							step="any"
							inputmode="decimal"
							required
						/>
						<select bind:value={unit} aria-label="Unit">
							<option value="GB">GB</option>
							<option value="TB">TB</option>
						</select>
					</span>
				</label>

				{#if saveError !== null}
					<p class="notice error" role="alert">{saveError}</p>
				{:else if saved}
					<p class="notice success" role="status">Saved. The node offers the new space now.</p>
				{/if}

				<button type="submit" disabled={saving}>{saving ? 'Saving…' : 'Save'}</button>
			</form>
		</section>
	{/if}
</div>
