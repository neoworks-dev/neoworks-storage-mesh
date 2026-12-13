import assert from 'node:assert/strict';
import { test } from 'node:test';

import type { OnboardingStatus } from '../api.ts';
import {
	currentView,
	DEFAULT_OFFERED_BYTES,
	speedTestPassed,
	startingBytes,
	wizardSteps
} from './wizard.ts';

/** A node that has done nothing yet, with changes for the case at hand. */
function statusWith(changes: Partial<OnboardingStatus>): OnboardingStatus {
	return {
		next_step: 'speed_test',
		minimum_upload_bits_per_second: 25_000_000,
		speed_test: null,
		account_email: null,
		space_chosen: false,
		offered_bytes: null,
		...changes
	};
}

const passedTest = {
	upload_bits_per_second: 40_000_000,
	download_bits_per_second: 90_000_000,
	passed: true,
	message: 'Fast enough.',
	measured_at: 1_800_000_000
};

test('a node follows the step it names', () => {
	assert.equal(currentView(statusWith({ next_step: 'speed_test' }), false), 'speed_test');
	assert.equal(currentView(statusWith({ next_step: 'account' }), false), 'account');
	assert.equal(currentView(statusWith({ next_step: 'space' }), false), 'space');
	assert.equal(currentView(statusWith({ next_step: null }), false), 'done');
});

test('the estimate shows between a passed speed test and the account', () => {
	const afterTest = statusWith({ next_step: 'account', speed_test: passedTest });
	assert.equal(currentView(afterTest, true), 'estimate');
	assert.equal(currentView(afterTest, false), 'account');
});

test('the estimate waits for no other step', () => {
	assert.equal(currentView(statusWith({ next_step: 'space' }), true), 'space');
	assert.equal(currentView(statusWith({ next_step: null }), true), 'done');
	assert.equal(currentView(statusWith({ next_step: 'speed_test' }), true), 'speed_test');
});

test('the indicator ticks the steps before the current one', () => {
	const states = wizardSteps('account').map((step) => step.state);
	assert.deepEqual(states, ['done', 'done', 'current', 'upcoming', 'upcoming']);
	const first = wizardSteps('speed_test').map((step) => step.state);
	assert.deepEqual(first, ['current', 'upcoming', 'upcoming', 'upcoming', 'upcoming']);
});

test('the indicator ticks every step when setup is done', () => {
	const states = wizardSteps('done').map((step) => step.state);
	assert.deepEqual(states, ['done', 'done', 'done', 'done', 'done']);
});

test('the estimate starts from the space offered, or from a default', () => {
	assert.equal(startingBytes(statusWith({ offered_bytes: 500_000_000_000 })), 500_000_000_000);
	assert.equal(startingBytes(statusWith({ offered_bytes: null })), DEFAULT_OFFERED_BYTES);
});

test('a speed test passes only when the node says so', () => {
	assert.equal(speedTestPassed(statusWith({ speed_test: null })), false);
	assert.equal(speedTestPassed(statusWith({ speed_test: { ...passedTest, passed: false } })), false);
	assert.equal(speedTestPassed(statusWith({ speed_test: passedTest })), true);
});
