/**
 * Which screen the onboarding wizard shows, and how its step indicator looks.
 * The node says which step comes next; the one screen the node has no step
 * for, the estimate between the speed test and the account, is added here.
 * Nothing here talks to the node, so it can be tested on its own.
 */

import type { OnboardingStatus } from '../api.ts';
import { BYTES_PER_TB } from '../format.ts';

/** The space the wizard starts from when neither the node nor the operator named one. */
export const DEFAULT_OFFERED_BYTES = BYTES_PER_TB;

/** A screen of the wizard, in the order the operator goes through them. */
export type WizardView = 'speed_test' | 'estimate' | 'account' | 'space' | 'done';

/** How a step shows in the indicator. */
export type StepState = 'done' | 'current' | 'upcoming';

/** One entry of the step indicator. */
export interface WizardStep {
	view: WizardView;
	label: string;
	state: StepState;
}

const WIZARD_STEPS: { view: WizardView; label: string }[] = [
	{ view: 'speed_test', label: 'Speed test' },
	{ view: 'estimate', label: 'Estimate' },
	{ view: 'account', label: 'Account' },
	{ view: 'space', label: 'Space' },
	{ view: 'done', label: 'Done' }
];

/**
 * The screen to show for what the node says. `estimateOpen` is whether the
 * speed test passed during this visit and the operator has not yet read the
 * estimate: the node's next step is the account by then, but the estimate
 * comes first. A page that reloads has no estimate to show and goes straight
 * to the node's step, as the node's API describes.
 */
export function currentView(status: OnboardingStatus, estimateOpen: boolean): WizardView {
	if (status.next_step === null) {
		return 'done';
	}
	if (status.next_step === 'account' && estimateOpen) {
		return 'estimate';
	}
	return status.next_step;
}

/** The indicator's steps for the screen shown: those before it are done, those after wait. */
export function wizardSteps(view: WizardView): WizardStep[] {
	const viewIndex = WIZARD_STEPS.findIndex((step) => step.view === view);
	return WIZARD_STEPS.map((step, index) => {
		// When everything is done the last step is done as well.
		if (view === 'done' || index < viewIndex) {
			return { ...step, state: 'done' };
		}
		if (index === viewIndex) {
			return { ...step, state: 'current' };
		}
		return { ...step, state: 'upcoming' };
	});
}

/** The space to start the estimate from: what the node offers now, or a default. */
export function startingBytes(status: OnboardingStatus): number {
	return status.offered_bytes ?? DEFAULT_OFFERED_BYTES;
}

/** Whether the newest speed test reached the minimum. */
export function speedTestPassed(status: OnboardingStatus): boolean {
	return status.speed_test?.passed === true;
}
