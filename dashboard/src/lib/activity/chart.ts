/**
 * The arithmetic behind the hourly bar charts: how tall the axis is and where
 * each bar sits. It does no drawing, so it can be tested on its own.
 */

/** Where one layer of a bar sits, in the chart's own units with 0 at the top. */
export interface BarSegment {
	y: number;
	height: number;
}

/** The steps an axis can end on within a power of ten: 1, 2 and 5. */
const NICE_STEPS = [1, 2, 5, 10];

/**
 * The smallest round number (1, 2, 5, 10, 20, 50, 100 …) that is at least
 * `value`, for the top of an axis. An axis never ends below 1, so a chart
 * with nothing counted still has a scale.
 */
export function niceCeiling(value: number): number {
	if (value <= 1) {
		return 1;
	}
	const magnitude = 10 ** Math.floor(Math.log10(value));
	for (const step of NICE_STEPS) {
		if (step * magnitude >= value) {
			return step * magnitude;
		}
	}
	// Unreachable: the last step is 10 times the magnitude, which is above `value`.
	return 10 * magnitude;
}

/**
 * The segments of every bar, stacked from the bottom. `valuesByLayer` has one
 * list per layer and every list has one value per hour. The result has one
 * entry per hour, each with one segment per layer in the same order.
 *
 * A layer of 0 gets a segment of height 0, so the layers keep their place.
 */
export function stackSegments(
	valuesByLayer: number[][],
	ceiling: number,
	chartHeight: number
): BarSegment[][] {
	const hourCount = valuesByLayer[0]?.length ?? 0;
	const hours: BarSegment[][] = [];
	for (let hour = 0; hour < hourCount; hour += 1) {
		let bottom = chartHeight;
		const segments: BarSegment[] = [];
		for (const values of valuesByLayer) {
			const height = (values[hour] / ceiling) * chartHeight;
			segments.push({ y: bottom - height, height });
			bottom -= height;
		}
		hours.push(segments);
	}
	return hours;
}

/** The tallest bar when the layers are stacked, which decides how far up the axis goes. */
export function tallestStack(valuesByLayer: number[][]): number {
	const hourCount = valuesByLayer[0]?.length ?? 0;
	let tallest = 0;
	for (let hour = 0; hour < hourCount; hour += 1) {
		let stack = 0;
		for (const values of valuesByLayer) {
			stack += values[hour];
		}
		tallest = Math.max(tallest, stack);
	}
	return tallest;
}
