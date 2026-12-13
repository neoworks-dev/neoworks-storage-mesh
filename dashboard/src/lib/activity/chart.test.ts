import assert from 'node:assert/strict';
import { test } from 'node:test';

import { niceCeiling, stackSegments, tallestStack } from './chart.ts';

test('an axis ends on 1, 2 or 5 times a power of ten', () => {
	assert.equal(niceCeiling(0), 1);
	assert.equal(niceCeiling(1), 1);
	assert.equal(niceCeiling(2), 2);
	assert.equal(niceCeiling(3), 5);
	assert.equal(niceCeiling(7), 10);
	assert.equal(niceCeiling(10), 10);
	assert.equal(niceCeiling(11), 20);
	assert.equal(niceCeiling(130), 200);
	assert.equal(niceCeiling(5_001), 10_000);
});

test('the axis is never below the tallest bar', () => {
	for (let value = 0; value < 3_000; value += 7) {
		assert.ok(niceCeiling(value) >= value, `ceiling of ${value}`);
	}
});

test('layers stack from the bottom of the chart', () => {
	const segments = stackSegments(
		[
			[10, 0],
			[5, 20]
		],
		20,
		100
	);
	assert.deepEqual(segments, [
		[
			{ y: 50, height: 50 },
			{ y: 25, height: 25 }
		],
		[
			{ y: 100, height: 0 },
			{ y: 0, height: 100 }
		]
	]);
});

test('no layers means no bars', () => {
	assert.deepEqual(stackSegments([], 1, 100), []);
	assert.equal(tallestStack([]), 0);
});

test('the tallest stack adds the layers of one hour', () => {
	assert.equal(
		tallestStack([
			[3, 1, 0],
			[0, 4, 2]
		]),
		5
	);
});
