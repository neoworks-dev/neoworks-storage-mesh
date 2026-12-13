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
		/** `warning` marks a number that needs a look, `danger` one that failed. */
		tone?: 'default' | 'warning' | 'danger';
	} = $props();

	const toneClasses = {
		default: 'text-text',
		warning: 'text-warning',
		danger: 'text-danger'
	};
</script>

<div class="flex min-w-0 flex-col gap-0.5">
	<span class="tabular-nums {size === 'lg' ? 'text-heading' : 'text-title'} {toneClasses[tone]}">
		{value}
	</span>
	<span class="text-caption text-muted">{label}</span>
	{#if detail !== undefined}
		<span class="text-caption text-faint tabular-nums">{detail}</span>
	{/if}
</div>
