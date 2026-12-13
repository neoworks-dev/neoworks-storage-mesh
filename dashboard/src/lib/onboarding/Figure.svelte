<script lang="ts">
	/** One measured or estimated number, large, with a short label above it. */
	let {
		label,
		value,
		detail = undefined,
		problem = false
	}: {
		label: string;
		value: string;
		/** A small line under the number, such as the price it comes from. */
		detail?: string;
		/** Shows the number in the error colour, for a result that did not pass. */
		problem?: boolean;
	} = $props();
</script>

<div class="flex min-w-0 flex-col gap-1">
	<span class="text-xs text-muted">{label}</span>
	<span class="text-2xl font-semibold {problem ? 'text-red' : 'text-default'}">{value}</span>
	{#if detail !== undefined}
		<span class="text-xs text-muted">{detail}</span>
	{/if}
</div>
