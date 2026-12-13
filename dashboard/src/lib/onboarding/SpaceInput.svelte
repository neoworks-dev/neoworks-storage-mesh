<script lang="ts">
	/**
	 * A size to offer, typed as a number of GB or TB. `bytes` follows what the
	 * person types, and is `null` while the box is empty or not above zero.
	 */
	import { bytesFromUnit, splitIntoUnit } from '../format.ts';

	let { bytes = $bindable(null) }: { bytes: number | null } = $props();

	// The box shows what it started with and then belongs to the person typing:
	// writing the number back into it would eat a "1." on its way to "1.5".
	const start = splitIntoUnit(bytes ?? 0);
	const startAmount = bytes === null ? '' : start.amount;
	let unit = $state<'GB' | 'TB'>(start.unit);
	let amount = $state<number | null>(bytes === null ? null : start.amount);

	/** Tells the page the size now in the box, or `null` when it is not a size. */
	function publish() {
		if (amount === null || !(amount > 0)) {
			bytes = null;
			return;
		}
		bytes = bytesFromUnit(amount, unit);
	}

	function readAmount(event: Event & { currentTarget: HTMLInputElement }) {
		// An empty box, or one holding half a number, reads as NaN.
		const typed = event.currentTarget.valueAsNumber;
		amount = Number.isNaN(typed) ? null : typed;
		publish();
	}

	function readUnit(event: Event & { currentTarget: HTMLSelectElement }) {
		unit = event.currentTarget.value === 'TB' ? 'TB' : 'GB';
		publish();
	}
</script>

<span class="field-row">
	<input
		type="number"
		value={startAmount}
		oninput={readAmount}
		min="0"
		step="any"
		inputmode="decimal"
		aria-label="Amount of space"
		required
	/>
	<select value={unit} onchange={readUnit} aria-label="Unit">
		<option value="GB">GB</option>
		<option value="TB">TB</option>
	</select>
</span>
