<script lang="ts">
	/** A bar showing how much of the offered space is used. */

	/** A bar this full or fuller is shown in the warning colour. */
	const NEARLY_FULL_PERCENT = 90;

	let { percent }: { percent: number } = $props();
</script>

<div
	class="h-2 w-full overflow-hidden rounded-full bg-raised"
	role="progressbar"
	aria-label="Space used"
	aria-valuemin="0"
	aria-valuemax="100"
	aria-valuenow={Math.round(percent)}
>
	<div
		class="h-full rounded-full transition-[width] duration-slow {percent >= NEARLY_FULL_PERCENT
			? 'bg-amber'
			: 'bg-default'}"
		style:width="{percent}%"
	></div>
</div>
