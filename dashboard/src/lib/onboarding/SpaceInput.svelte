<script lang="ts">
	/**
	 * A size to offer, typed as a number of GB or TB or set with a slider.
	 * `bytes` follows what the person types, and is `null` while the box is
	 * empty or not above zero.
	 */
	import { Select, Slider } from '@neoworks-dev/ui';

	import TextField from '../TextField.svelte';
	import { BYTES_PER_GB, bytesFromUnit, splitIntoUnit } from '../format.ts';

	/** The slider covers 100 GB to 10 TB; larger sizes are typed. */
	const SLIDER_MIN_GB = 100;
	const SLIDER_MAX_GB = 10_000;
	const SLIDER_STEP_GB = 100;

	let { bytes = $bindable(null), label }: { bytes: number | null; label: string } = $props();

	// The box shows what it started with and then belongs to the person typing:
	// writing the number back into it would eat a "1." on its way to "1.5".
	// Only the slider replaces the text.
	const start = splitIntoUnit(bytes ?? 0);
	let unit = $state<'GB' | 'TB'>(start.unit);
	let amountText = $state(bytes === null ? '' : String(start.amount));

	let sliderGigabytes = $derived(bytes === null ? 0 : bytes / BYTES_PER_GB);

	/** Tells the page the size now in the box, or `null` when it is not a size. */
	function publish() {
		// A comma is a decimal point in much of the world.
		const amount = Number(amountText.replace(',', '.'));
		if (amountText.trim() === '' || !Number.isFinite(amount) || !(amount > 0)) {
			bytes = null;
			return;
		}
		bytes = bytesFromUnit(amount, unit);
	}

	function readAmount(event: Event & { currentTarget: HTMLInputElement }) {
		amountText = event.currentTarget.value;
		publish();
	}

	function readUnit(value: string | string[]) {
		unit = value === 'TB' ? 'TB' : 'GB';
		publish();
	}

	function readSlider(gigabytes: number) {
		const chosen = splitIntoUnit(gigabytes * BYTES_PER_GB);
		unit = chosen.unit;
		amountText = String(chosen.amount);
		publish();
	}
</script>

<div class="flex flex-col gap-3">
	<div class="flex items-end gap-2">
		<TextField
			{label}
			value={amountText}
			oninput={readAmount}
			inputmode="decimal"
			autocomplete="off"
		/>
		<!-- The select takes no class, so its button is stretched to the field's height from here. -->
		<div class="w-24 shrink-0 [&>div>button]:h-11">
			<Select
				value={unit}
				onChange={readUnit}
				options={[
					{ value: 'GB', label: 'GB' },
					{ value: 'TB', label: 'TB' }
				]}
			/>
		</div>
	</div>
	<Slider
		label={label}
		value={sliderGigabytes}
		min={SLIDER_MIN_GB}
		max={SLIDER_MAX_GB}
		step={SLIDER_STEP_GB}
		oninput={readSlider}
	/>
</div>
