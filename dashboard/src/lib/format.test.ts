import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
	bytesFromUnit,
	formatBitsPerSecond,
	formatBytes,
	formatClass,
	formatClockTime,
	formatEuros,
	formatPassRate,
	formatPricePerTb,
	formatRelative,
	formatSpan,
	formatTokens,
	formatUptime,
	formatWait,
	percentOf,
	splitIntoUnit
} from './format.ts';

test('sizes use decimal units with about three significant digits', () => {
	assert.equal(formatBytes(0), '0 B');
	assert.equal(formatBytes(999), '999 B');
	assert.equal(formatBytes(1_500_000), '1.5 MB');
	assert.equal(formatBytes(320_000_000_000), '320 GB');
	assert.equal(formatBytes(1_500_000_000_000), '1.5 TB');
	assert.equal(formatBytes(12_340_000_000_000), '12.3 TB');
});

test('speeds are in megabits per second', () => {
	assert.equal(formatBitsPerSecond(25_000_000), '25 Mbit/s');
	assert.equal(formatBitsPerSecond(4_500_000), '4.5 Mbit/s');
	assert.equal(formatBitsPerSecond(2_000_000_000), '2 Gbit/s');
});

test('uptime is days and hours, then smaller units for a young node', () => {
	assert.equal(formatUptime(3 * 86_400 + 4 * 3_600 + 59), '3 days 4 hours');
	assert.equal(formatUptime(86_400 + 3_600), '1 day 1 hour');
	assert.equal(formatUptime(2 * 3_600 + 5 * 60), '2 hours 5 minutes');
	assert.equal(formatUptime(90), '1 minute');
	assert.equal(formatUptime(40), '40 seconds');
	assert.equal(formatUptime(0), '0 seconds');
});

test('waits name minutes and seconds', () => {
	assert.equal(formatWait(60), '1 minute');
	assert.equal(formatWait(90), '1 minute 30 seconds');
	assert.equal(formatWait(45), '45 seconds');
	assert.equal(formatWait(3_600), '60 minutes');
});

test('a token is worth 0.1 euro cents', () => {
	assert.equal(formatEuros(1_000_000_000), '€1.00');
	assert.equal(formatEuros(8_000 * 1_000_000), '€8.00');
	assert.equal(formatEuros(0), '€0.00');
	// Under a cent, two decimals would show nothing.
	assert.equal(formatEuros(2_500_000), '€0.0025');
	assert.equal(formatPricePerTb(8_000), '€8.00 per TB and month');
});

test('a bar is never past full and never divides by zero', () => {
	assert.equal(percentOf(25, 100), 25);
	assert.equal(percentOf(120, 100), 100);
	assert.equal(percentOf(5, 0), 0);
});

test('classes are named with a capital', () => {
	assert.equal(formatClass('archive'), 'Archive');
	assert.equal(formatClass('fast'), 'Fast');
});

test('space is split into the unit it reads best in', () => {
	assert.deepEqual(splitIntoUnit(500_000_000_000), { amount: 500, unit: 'GB' });
	assert.deepEqual(splitIntoUnit(1_000_000_000_000), { amount: 1, unit: 'TB' });
	assert.deepEqual(splitIntoUnit(2_500_000_000_000), { amount: 2.5, unit: 'TB' });
	assert.deepEqual(splitIntoUnit(999_000_000_000), { amount: 999, unit: 'GB' });
});

test('space typed in GB or TB becomes whole bytes', () => {
	assert.equal(bytesFromUnit(500, 'GB'), 500_000_000_000);
	assert.equal(bytesFromUnit(1.5, 'TB'), 1_500_000_000_000);
	assert.equal(bytesFromUnit(0.1, 'GB'), 100_000_000);
});

test('tokens show more decimals the fewer there are', () => {
	assert.equal(formatTokens(1_250_000_000), '1,250 tokens');
	assert.equal(formatTokens(12_500_000), '12.5 tokens');
	assert.equal(formatTokens(1_000_000), '1 token');
	assert.equal(formatTokens(2_500), '0.0025 tokens');
	assert.equal(formatTokens(0), '0 tokens');
});

test('a pass rate rounds down, so one miss never reads as 100%', () => {
	assert.equal(formatPassRate(1_000, 1_000), '100%');
	assert.equal(formatPassRate(9_999, 10_000), '99.9%');
	assert.equal(formatPassRate(99_999, 100_000), '99.9%');
	assert.equal(formatPassRate(58, 100), '58%');
	assert.equal(formatPassRate(0, 4), '0%');
	assert.equal(formatPassRate(0, 0), null);
	// Passing more than asked cannot happen, but must not read above 100%.
	assert.equal(formatPassRate(5, 4), '100%');
});

test('a moment is named by its distance from now, in one unit', () => {
	const now = 1_800_000_000;
	assert.equal(formatRelative(now + 3 * 86_400 + 600, now), 'in 3 days');
	assert.equal(formatRelative(now - 2 * 86_400, now), '2 days ago');
	assert.equal(formatRelative(now - 3 * 3_600 - 59, now), '3 hours ago');
	assert.equal(formatRelative(now + 5 * 60, now), 'in 5 minutes');
	assert.equal(formatRelative(now + 20, now), 'now');
	assert.equal(formatRelative(now - 20, now), 'now');
});

test('a span names its largest exact unit', () => {
	assert.equal(formatSpan(7 * 86_400), '7 days');
	assert.equal(formatSpan(86_400), '1 day');
	assert.equal(formatSpan(36 * 3_600), '36 hours');
	assert.equal(formatSpan(90), '1 minute 30 seconds');
});

test('a clock time has two-digit hours and minutes, and no 24:00', () => {
	for (let hour = 0; hour < 24; hour += 1) {
		const text = formatClockTime(1_800_000_000 + hour * 3_600);
		assert.match(text, /^([01]\d|2[0-3]):[0-5]\d$/);
	}
});
