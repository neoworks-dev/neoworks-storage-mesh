<script lang="ts">
	/**
	 * A bar chart of one count for each hour, drawn by hand as SVG because the
	 * design system has no chart. It has no text inside the SVG, which is
	 * stretched to the card's width, so the axis labels are HTML and stay sharp
	 * on a phone. Layers are stacked from the bottom, and the colours are the
	 * design system's tokens, so light and dark mode need nothing here.
	 */
	import { Card } from '@neoworks-dev/ui';

	import { formatClockTime, formatCount } from '../format.ts';
	import { niceCeiling, stackSegments, tallestStack } from './chart.ts';

	/** The colour of one part of every bar. */
	type Tone = 'blue' | 'green' | 'red';

	/** One part of every bar: what it counts, and its colour. */
	interface Layer {
		label: string;
		tone: Tone;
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

	// Written out in full so that Tailwind finds each class name.
	const barClasses: Record<Tone, string> = {
		blue: 'fill-lake',
		green: 'fill-pine',
		red: 'fill-rock'
	};
	const swatchClasses: Record<Tone, string> = {
		blue: 'bg-lake',
		green: 'bg-pine',
		red: 'bg-rock'
	};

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

<div class="min-w-0">
	<Card variant="elevated">
		<div class="flex flex-col gap-3">
			<div class="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1">
				<h3 class="text-body-small font-medium">{title}</h3>
				{#if layers.length > 1}
					<ul class="flex gap-3 text-caption text-muted">
						{#each layers as layer (layer.label)}
							<li class="flex items-center gap-1.5">
								<span class="size-2 rounded-full {swatchClasses[layer.tone]}"></span>
								{layer.label}
							</li>
						{/each}
					</ul>
				{/if}
			</div>

			<div class="flex h-28 gap-2">
				<div
					class="flex w-8 flex-none flex-col justify-between text-right text-caption leading-none text-faint tabular-nums"
					aria-hidden="true"
				>
					<span>{formatCount(ceiling)}</span>
					<span>0</span>
				</div>

				<svg
					class="block h-full min-w-0 flex-1 overflow-visible"
					viewBox="0 0 {WIDTH} {HEIGHT}"
					preserveAspectRatio="none"
					role="img"
					aria-label={summary}
				>
					<line
						class="stroke-line [vector-effect:non-scaling-stroke] [stroke-dasharray:3_3]"
						x1="0"
						y1="0"
						x2={WIDTH}
						y2="0"
					/>
					<line
						class="stroke-line [vector-effect:non-scaling-stroke] [stroke-dasharray:3_3]"
						x1="0"
						y1={HEIGHT / 2}
						x2={WIDTH}
						y2={HEIGHT / 2}
					/>
					{#each hourStarts as _, hour (hour)}
						<g>
							<title>{describeHour(hour)}</title>
							<!-- A faint slot behind every hour, so quiet hours show as empty, not missing. -->
							<rect
								class="fill-sunken"
								x={hour * slotWidth + BAR_MARGIN}
								y="0"
								width={slotWidth - 2 * BAR_MARGIN}
								height={HEIGHT}
							/>
							{#each segments[hour] as segment, layerIndex (layerIndex)}
								{#if segment.height > 0}
									<rect
										class={barClasses[layers[layerIndex].tone]}
										x={hour * slotWidth + BAR_MARGIN}
										y={segment.y}
										width={slotWidth - 2 * BAR_MARGIN}
										height={segment.height}
									/>
								{/if}
							{/each}
						</g>
					{/each}
					<line
						class="stroke-line-strong [vector-effect:non-scaling-stroke]"
						x1="0"
						y1={HEIGHT}
						x2={WIDTH}
						y2={HEIGHT}
					/>
				</svg>
			</div>

			<div class="flex justify-between pl-10 text-caption text-faint" aria-hidden="true">
				<span>{formatClockTime(hourStarts[0])}</span>
				<span>now</span>
			</div>

			{#if total === 0}
				<p class="text-caption text-faint">No activity</p>
			{/if}
		</div>
	</Card>
</div>
