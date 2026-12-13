<script lang="ts">
	/**
	 * A bar chart of one count for each hour, drawn by hand as SVG. It has no
	 * text inside the SVG, which is stretched to the card's width, so the axis
	 * labels are HTML and stay sharp and readable on a phone. Layers are
	 * stacked from the bottom, and the colours come from the page's variables,
	 * so light and dark mode need nothing here.
	 */
	import { formatClockTime, formatCount } from '../format.ts';
	import { niceCeiling, stackSegments, tallestStack } from './chart.ts';

	/** One part of every bar: what it counts, and whether it is a good or a bad outcome. */
	interface Layer {
		label: string;
		tone: 'good' | 'bad';
		/** One value for each hour, in the order of `hourStarts`. */
		values: number[];
	}

	let { title, hourStarts, layers }: { title: string; hourStarts: number[]; layers: Layer[] } =
		$props();

	/** The chart's own width and height. The SVG scales both to its box. */
	const WIDTH = 240;
	const HEIGHT = 100;

	/** The width left empty at each side of a bar, so bars have gaps between them. */
	const BAR_MARGIN = 1.5;

	let valuesByLayer = $derived(layers.map((layer) => layer.values));
	let ceiling = $derived(niceCeiling(tallestStack(valuesByLayer)));
	let segments = $derived(stackSegments(valuesByLayer, ceiling, HEIGHT));
	let slotWidth = $derived(WIDTH / Math.max(1, hourStarts.length));
	let total = $derived(
		layers.reduce((sum, layer) => sum + layer.values.reduce((a, b) => a + b, 0), 0)
	);

	/** The words a screen reader gets instead of the bars. */
	let summary = $derived(
		`${title} for each of the last ${hourStarts.length} hours. ` +
			layers
				.map(
					(layer) =>
						`${layer.label}: ${formatCount(layer.values.reduce((a, b) => a + b, 0))}.`
				)
				.join(' ')
	);

	/** What hovering over an hour says. */
	function describeHour(hour: number): string {
		const parts = layers.map((layer) => `${formatCount(layer.values[hour])} ${layer.label.toLowerCase()}`);
		return `${formatClockTime(hourStarts[hour])}: ${parts.join(', ')}`;
	}
</script>

<figure class="card">
	<figcaption>
		<h3>{title}</h3>
		{#if layers.length > 1}
			<ul class="legend">
				{#each layers as layer (layer.label)}
					<li><span class="swatch {layer.tone}"></span>{layer.label}</li>
				{/each}
			</ul>
		{/if}
	</figcaption>

	<div class="plot">
		<div class="y-axis" aria-hidden="true">
			<span>{formatCount(ceiling)}</span>
			<span>0</span>
		</div>

		<svg
			viewBox="0 0 {WIDTH} {HEIGHT}"
			preserveAspectRatio="none"
			role="img"
			aria-label={summary}
		>
			<line class="grid" x1="0" y1="0" x2={WIDTH} y2="0" />
			<line class="grid" x1="0" y1={HEIGHT / 2} x2={WIDTH} y2={HEIGHT / 2} />
			{#each hourStarts as _, hour (hour)}
				<g>
					<title>{describeHour(hour)}</title>
					<!-- A faint slot behind every hour, so quiet hours show as empty, not missing. -->
					<rect
						class="slot"
						x={hour * slotWidth + BAR_MARGIN}
						y="0"
						width={slotWidth - 2 * BAR_MARGIN}
						height={HEIGHT}
					/>
					{#each segments[hour] as segment, layerIndex (layerIndex)}
						{#if segment.height > 0}
							<rect
								class={layers[layerIndex].tone}
								x={hour * slotWidth + BAR_MARGIN}
								y={segment.y}
								width={slotWidth - 2 * BAR_MARGIN}
								height={segment.height}
							/>
						{/if}
					{/each}
				</g>
			{/each}
			<line class="base" x1="0" y1={HEIGHT} x2={WIDTH} y2={HEIGHT} />
		</svg>
	</div>

	<div class="x-axis" aria-hidden="true">
		<span>{formatClockTime(hourStarts[0])}</span>
		<span>now</span>
	</div>

	{#if total === 0}
		<p class="muted small">Nothing in the last {hourStarts.length} hours.</p>
	{/if}
</figure>

<style>
	figure {
		margin: 0;
		min-width: 0;
	}

	figcaption {
		display: flex;
		flex-wrap: wrap;
		align-items: baseline;
		justify-content: space-between;
		gap: 0.25rem 1rem;
	}

	.legend {
		display: flex;
		flex-wrap: wrap;
		gap: 0.25rem 1rem;
		margin: 0;
		padding: 0;
		list-style: none;
		font-size: 0.875rem;
		color: var(--muted);
	}

	.swatch {
		display: inline-block;
		width: 0.75rem;
		height: 0.75rem;
		border-radius: 0.2rem;
		margin-right: 0.35rem;
		vertical-align: -0.05rem;
	}

	.swatch.good {
		background: var(--accent);
	}

	.swatch.bad {
		background: var(--danger);
	}

	.plot {
		display: flex;
		gap: 0.5rem;
		height: 7.5rem;
	}

	.y-axis {
		display: flex;
		flex-direction: column;
		justify-content: space-between;
		font-size: 0.75rem;
		line-height: 1;
		color: var(--muted);
		font-variant-numeric: tabular-nums;
		text-align: right;
		flex: none;
		width: 3rem;
	}

	svg {
		flex: 1;
		min-width: 0;
		height: 100%;
		display: block;
		overflow: visible;
	}

	.slot {
		fill: var(--track);
		opacity: 0.55;
	}

	rect.good {
		fill: var(--accent);
	}

	rect.bad {
		fill: var(--danger);
	}

	/* The lines keep their width however far the chart is stretched. */
	line {
		vector-effect: non-scaling-stroke;
		stroke-width: 1;
	}

	line.grid {
		stroke: var(--border);
		stroke-dasharray: 3 3;
	}

	line.base {
		stroke: var(--muted);
	}

	.x-axis {
		display: flex;
		justify-content: space-between;
		/* Lines up under the bars, past the y-axis labels. */
		padding-left: 3.5rem;
		font-size: 0.75rem;
		color: var(--muted);
	}
</style>
