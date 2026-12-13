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

/** A count with thousands separators: `1,204`. */
export function formatCount(count: number): string {
	return formatNumber(count, 0);
}

/** A moment from Unix seconds, in the browser's time zone: `13 Dec 2026, 18:28`. */
export function formatDateTime(unixSeconds: number): string {
	return new Date(unixSeconds * 1000).toLocaleString(LOCALE, {
		day: 'numeric',
		month: 'short',
		year: 'numeric',
		hour: '2-digit',
		minute: '2-digit',
		hour12: false
	});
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
