/**
 * Numbers, sizes and times as people read them. Nothing here talks to the
 * node, so it can be tested on its own.
 *
 * Sizes are decimal, as the node counts them: a GB is 10^9 bytes and a TB is
 * 10^12. The text is English, so the numbers use English separators whatever
 * the browser's language is.
 */

import type { NodeClass } from './api.ts';

const LOCALE = 'en';

/** Bytes in a GB, as `--capacity-gb` counts. */
export const BYTES_PER_GB = 1_000_000_000;

/** Bytes in a TB, which is what prices are per. */
export const BYTES_PER_TB = 1_000_000_000_000;

/** Millionths of a token in a token. */
const MICROTOKENS_PER_TOKEN = 1_000_000;

/** A token is worth 0.1 euro cents, so 1,000 tokens are one euro. */
const TOKENS_PER_EURO = 1_000;

const SIZE_UNITS = ['B', 'kB', 'MB', 'GB', 'TB', 'PB'];

/** A number with at most `digits` decimals, and no trailing zeros. */
function formatNumber(value: number, digits: number): string {
	return value.toLocaleString(LOCALE, { maximumFractionDigits: digits });
}

/** A size such as `1.5 TB`, `320 GB` or `0 B`. Three significant digits at most. */
export function formatBytes(bytes: number): string {
	let unitIndex = 0;
	let value = bytes;
	while (value >= 1000 && unitIndex < SIZE_UNITS.length - 1) {
		value /= 1000;
		unitIndex += 1;
	}
	// Whole bytes need no decimals, and 100 or more of a unit does not either.
	let digits = 2;
	if (unitIndex === 0 || value >= 100) {
		digits = 0;
	} else if (value >= 10) {
		digits = 1;
	}
	return `${formatNumber(value, digits)} ${SIZE_UNITS[unitIndex]}`;
}

/** A speed such as `42 Mbit/s`, from bits per second. */
export function formatBitsPerSecond(bitsPerSecond: number): string {
	const megabits = bitsPerSecond / 1_000_000;
	if (megabits >= 1000) {
		return `${formatNumber(megabits / 1000, 1)} Gbit/s`;
	}
	if (megabits >= 10) {
		return `${formatNumber(megabits, 0)} Mbit/s`;
	}
	return `${formatNumber(megabits, 1)} Mbit/s`;
}

/** How long the node has been up: `3 days 4 hours`, `2 hours 5 minutes` or `40 seconds`. */
export function formatUptime(seconds: number): string {
	const days = Math.floor(seconds / 86_400);
	const hours = Math.floor((seconds % 86_400) / 3_600);
	const minutes = Math.floor((seconds % 3_600) / 60);
	if (days > 0) {
		return `${plural(days, 'day')} ${plural(hours, 'hour')}`;
	}
	if (hours > 0) {
		return `${plural(hours, 'hour')} ${plural(minutes, 'minute')}`;
	}
	if (minutes > 0) {
		return plural(minutes, 'minute');
	}
	return plural(Math.floor(seconds), 'second');
}

/** How long to wait, as the node's `Retry-After` gives it: `1 minute 30 seconds`. */
export function formatWait(seconds: number): string {
	const minutes = Math.floor(seconds / 60);
	const rest = seconds % 60;
	if (minutes === 0) {
		return plural(rest, 'second');
	}
	if (rest === 0) {
		return plural(minutes, 'minute');
	}
	return `${plural(minutes, 'minute')} ${plural(rest, 'second')}`;
}

/** `1 day` or `2 days`. */
function plural(count: number, unit: string): string {
	if (count === 1) {
		return `1 ${unit}`;
	}
	return `${formatNumber(count, 0)} ${unit}s`;
}

/** The euros an amount of microtokens is worth, such as `€8.00`. Amounts under a cent show four decimals. */
export function formatEuros(microtokens: number): string {
	const euros = microtokens / MICROTOKENS_PER_TOKEN / TOKENS_PER_EURO;
	const decimals = euros > 0 && euros < 0.01 ? 4 : 2;
	return euros.toLocaleString(LOCALE, {
		style: 'currency',
		currency: 'EUR',
		minimumFractionDigits: decimals,
		maximumFractionDigits: decimals
	});
}

/** A price in whole tokens per TB and month, in euros: `€8.00 per TB and month`. */
export function formatPricePerTb(tokensPerTbMonth: number): string {
	return `${formatEuros(tokensPerTbMonth * MICROTOKENS_PER_TOKEN)} per TB and month`;
}

/**
 * An amount of microtokens as tokens: `1,250 tokens`, `12.5 tokens`, `1 token`.
 * Small amounts get more decimals, so that a few microtokens do not show as zero.
 */
export function formatTokens(microtokens: number): string {
	const tokens = microtokens / MICROTOKENS_PER_TOKEN;
	let digits = 4;
	if (tokens >= 1000) {
		digits = 0;
	} else if (tokens >= 1) {
		digits = 2;
	}
	const text = formatNumber(tokens, digits);
	if (text === '1') {
		return '1 token';
	}
	return `${text} tokens`;
}

/** A count with thousands separators: `1,204`. */
export function formatCount(count: number): string {
	return formatNumber(count, 0);
}

/**
 * The share of asked audits that were passed, such as `99.9%`, or `null`
 * when none were asked. It rounds down, so that a single miss in thousands
 * never shows as `100%`.
 */
export function formatPassRate(passed: number, asked: number): string | null {
	if (asked <= 0) {
		return null;
	}
	// Integer arithmetic until the final division, so that 58% is not 57.9%.
	const tenthsOfPercent = Math.floor((Math.min(passed, asked) * 1000) / asked);
	return `${formatNumber(tenthsOfPercent / 10, 1)}%`;
}

/** A moment from Unix seconds, in the browser's time zone: `13 Dec 2026, 18:28`. */
export function formatDateTime(unixSeconds: number): string {
	return new Date(unixSeconds * 1000).toLocaleString(LOCALE, {
		day: 'numeric',
		month: 'short',
		year: 'numeric',
		hour: '2-digit',
		minute: '2-digit',
		// `hour12: false` makes some browsers write midnight as 24:00.
		hourCycle: 'h23'
	});
}

/** The clock time of a moment from Unix seconds, in the browser's time zone: `18:00`. */
export function formatClockTime(unixSeconds: number): string {
	return new Date(unixSeconds * 1000).toLocaleTimeString(LOCALE, {
		hour: '2-digit',
		minute: '2-digit',
		hourCycle: 'h23'
	});
}

/** The units of `formatRelative`, the largest first, with their length in seconds. */
const RELATIVE_UNITS: [Intl.RelativeTimeFormatUnit, number][] = [
	['day', 86_400],
	['hour', 3_600],
	['minute', 60]
];

/**
 * How far a moment is from `nowSeconds`, in words: `in 3 days`, `2 hours ago`,
 * `now`. Both are Unix seconds. It names one unit and cuts off the rest.
 */
export function formatRelative(unixSeconds: number, nowSeconds: number): string {
	const formatter = new Intl.RelativeTimeFormat(LOCALE, { numeric: 'auto' });
	const difference = unixSeconds - nowSeconds;
	for (const [unit, unitSeconds] of RELATIVE_UNITS) {
		if (Math.abs(difference) >= unitSeconds) {
			return formatter.format(Math.trunc(difference / unitSeconds), unit);
		}
	}
	return formatter.format(0, 'second');
}

/** A length of time in the largest whole unit that fits it exactly: `7 days`, `36 hours`, `90 seconds`. */
export function formatSpan(seconds: number): string {
	if (seconds % 86_400 === 0) {
		return plural(seconds / 86_400, 'day');
	}
	if (seconds % 3_600 === 0) {
		return plural(seconds / 3_600, 'hour');
	}
	return formatWait(seconds);
}

/** The share of `part` in `whole`, from 0 to 100, for a bar. Zero when there is no whole. */
export function percentOf(part: number, whole: number): number {
	if (whole <= 0) {
		return 0;
	}
	return Math.min(100, (part / whole) * 100);
}

/** An amount of space split for a form: a number and the unit it reads best in. */
export interface SpaceAmount {
	amount: number;
	unit: 'GB' | 'TB';
}

/** Bytes as a number of TB when there is at least one, otherwise of GB, to three decimals. */
export function splitIntoUnit(bytes: number): SpaceAmount {
	if (bytes >= BYTES_PER_TB) {
		return { amount: Math.round((bytes / BYTES_PER_TB) * 1000) / 1000, unit: 'TB' };
	}
	return { amount: Math.round((bytes / BYTES_PER_GB) * 1000) / 1000, unit: 'GB' };
}

/** A price class by name: `Archive`, `Standard` or `Fast`. */
export function formatClass(nodeClass: NodeClass): string {
	return nodeClass.charAt(0).toUpperCase() + nodeClass.slice(1);
}

/** The bytes of an amount in GB or TB, rounded to whole bytes. */
export function bytesFromUnit(amount: number, unit: 'GB' | 'TB'): number {
	if (unit === 'TB') {
		return Math.round(amount * BYTES_PER_TB);
	}
	return Math.round(amount * BYTES_PER_GB);
}
