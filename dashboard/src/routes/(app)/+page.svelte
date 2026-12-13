<script lang="ts">
	/** Overview: how much space the node offers and uses, and how to change it. */
	import {
		Button,
		Card,
		List,
		ListItem,
		ProgressIndicator,
		Select,
		StatusBadge,
		TextField
	} from '@neoworks-dev/ui';
	import RocketIcon from 'phosphor-svelte/lib/RocketIcon';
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
	import Figure from '#lib/Figure.svelte';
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

	/** The amount as typed: a text field holds text, and the number is read on save. */
	let amountText = $state('');
	let unit = $state<'GB' | 'TB'>('GB');
	let saving = $state(false);
	let saveError = $state<string | null>(null);
	let saved = $state(false);

	let usedPercent = $derived(
		status?.offered_bytes == null ? 0 : percentOf(status.used_bytes, status.offered_bytes)
	);
	let nearlyFull = $derived(usedPercent >= NEARLY_FULL_PERCENT);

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
			amountText = '';
			unit = 'GB';
			return;
		}
		const split = splitIntoUnit(capacityBytes);
		amountText = String(split.amount);
		unit = split.unit;
	}

	async function save(event: SubmitEvent) {
		event.preventDefault();
		saved = false;
		saveError = null;
		// An empty field reads as 0, which is refused like any amount that is not above zero.
		const amount = Number(amountText);
		if (!(amount > 0)) {
			saveError = 'Enter an amount above zero.';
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

<div class="flex flex-col gap-4">
	{#if setupUnfinished}
		<List variant="card">
			<ListItem headline="Finish setup" icon={RocketIcon} href={resolve('/(app)/onboarding')} chevron />
		</List>
	{/if}

	{#if loadError !== null}
		<p class="text-body-small text-danger" role="alert">{loadError}</p>
	{:else if status === null || settings === null}
		<ProgressIndicator label="Loading" />
	{:else}
		<Card variant="elevated" padding="lg">
			<div class="flex flex-col gap-4">
				<div class="flex items-end justify-between gap-3">
					<Figure size="lg" value={formatBytes(status.used_bytes)} label="Stored" />
					{#if status.offered_bytes === null}
						<StatusBadge tone="warning">No space offered</StatusBadge>
					{:else}
						<span class="pb-5 text-body-small text-muted tabular-nums">
							of {formatBytes(status.offered_bytes)}
						</span>
					{/if}
				</div>

				{#if status.offered_bytes !== null}
					<!-- `inherit` takes the text colour, which turns the bar to the warning colour when nearly full. -->
					<ProgressIndicator
						label="Space used"
						value={usedPercent}
						tone={nearlyFull ? 'inherit' : 'default'}
						class={nearlyFull ? 'text-warning' : ''}
					/>
					<div class="flex justify-between text-caption text-muted tabular-nums">
						<span>{Math.round(usedPercent)}% used</span>
						<span>{formatBytes(status.free_bytes ?? 0)} free</span>
					</div>
				{/if}
			</div>
		</Card>

		<div class="grid grid-cols-2 gap-4">
			<Card variant="elevated" padding="lg">
				<Figure value={formatCount(status.pieces_held)} label="Pieces" />
			</Card>
			<Card variant="elevated" padding="lg">
				<Figure value={formatUptime(status.uptime_seconds)} label="Uptime" />
			</Card>
		</div>

		<Card variant="elevated" padding="lg">
			<form onsubmit={save} class="flex flex-col gap-4">
				<h2 class="text-title">Space offered</h2>

				<div class="flex items-start gap-2">
					<TextField
						label="Amount"
						bind:value={amountText}
						type="number"
						min="0"
						step="any"
						inputmode="decimal"
						supportingText="At least {formatBytes(settings.used_bytes)}"
						required
					/>
					<div class="w-28 shrink-0">
						<Select
							variant="filled"
							label="Unit"
							value={unit}
							onChange={(value) => (unit = value === 'TB' ? 'TB' : 'GB')}
							options={[
								{ value: 'GB', label: 'GB' },
								{ value: 'TB', label: 'TB' }
							]}
						/>
					</div>
				</div>

				{#if saveError !== null}
					<p class="text-body-small text-danger" role="alert">{saveError}</p>
				{/if}

				<div class="flex items-center gap-3">
					<Button type="submit" variant="primary" disabled={saving}>
						{saving ? 'Saving…' : 'Save'}
					</Button>
					{#if saved}
						<StatusBadge tone="success">Saved</StatusBadge>
					{/if}
				</div>
			</form>
		</Card>
	{/if}
</div>
