<script lang="ts">
	/** One number with its label beneath, and at most one muted line under that. */
	let {
		value,
		label,
		detail = undefined,
		size = 'md',
		tone = 'default'
	}: {
		value: string;
		label: string;
		/** A second, smaller line, such as the same amount in tokens. */
		detail?: string;
		size?: 'md' | 'lg';
		/** `amber` marks a number that needs a look. */
		tone?: 'default' | 'amber';
	} = $props();
</script>

<div class="flex min-w-0 flex-col gap-0.5">
	<span
		class="font-semibold tabular-nums {size === 'lg' ? 'text-4xl' : 'text-xl'} {tone === 'amber'
			? 'text-amber'
			: 'text-default'}"
	>
		{value}
	</span>
	<span class="text-xs text-muted">{label}</span>
	{#if detail !== undefined}
		<span class="text-xs text-dim tabular-nums">{detail}</span>
	{/if}
</div>
