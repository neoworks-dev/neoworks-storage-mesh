/**
 * The node's dashboard API, as the node's `crates/mesh-node/src/dashboard_api.rs`
 * says it. The types below mirror that file field by field, so when the Rust
 * side changes, this file changes with it.
 *
 * Numbers that are `u64` in Rust are `number` here. Bytes and microtokens stay
 * below 2^53 (9 PB, and 9 billion tokens), which is where a JavaScript number
 * stops being exact.
 *
 * Amounts are in microtokens: 1 token is 1,000,000 microtokens and is worth 0.1
 * euro cents. A TB is 10^12 bytes. Times are Unix seconds.
 */

import { goto } from '$app/navigation';
import { resolve } from '$app/paths';

/** The fewest characters a dashboard password has. */
export const MIN_PASSWORD_CHARS = 12;

/** The most bytes a dashboard password has, which the node enforces. */
export const MAX_PASSWORD_BYTES = 1024;

/** The price class a node is listed in. */
export type NodeClass = 'archive' | 'standard' | 'fast';

/** Whether setup is done and whether this browser is signed in. */
export interface SessionStatus {
	setup_done: boolean;
	signed_in: boolean;
}

/** The first visit: the code from the node's log and the password to set. */
export interface SetupRequest {
	setup_code: string;
	password: string;
}

/** A later visit. */
export interface LoginRequest {
	password: string;
}

/** What the node stores and how long it has been up. */
export interface NodeStatus {
	offered_bytes: number | null;
	used_bytes: number;
	free_bytes: number | null;
	pieces_held: number;
	uptime_seconds: number;
}

/** What the operator can change, and what limits it. */
export interface OperatorSettings {
	capacity_bytes: number | null;
	used_bytes: number;
}

/** The new space to offer, at least what pieces take now. */
export interface SettingsUpdate {
	capacity_bytes: number;
}

/** What the node earned, in microtokens. Earned in all is held plus released. */
export interface TokenEarnings {
	held_microtokens: number;
	released_microtokens: number;
	spendable_microtokens: number;
	operator_email: string | null;
}

/** What the node's space would earn at its price. The estimates are estimates. */
export interface EstimatedReturns {
	class: NodeClass | null;
	tokens_per_tb_month: number | null;
	offered_bytes: number | null;
	used_bytes: number;
	estimated_microtokens_per_month_if_full: number | null;
	estimated_microtokens_per_month_at_current_use: number | null;
	note: string;
}

/** How many of each thing the node counts. */
export interface ActivityCounts {
	pieces_stored: number;
	repairs_received: number;
	renewals: number;
	audits_asked: number;
	audits_passed: number;
}

/** What the node counted in one hour: the counts sit beside `hour_start`. */
export interface ActivityHour extends ActivityCounts {
	hour_start: number;
}

/** What the node has done: in all, and for each of the last 24 hours. */
export interface NodeActivity {
	counting_since: number;
	totals: ActivityCounts;
	hours: ActivityHour[];
}

/** What the operator's account keeps in the mesh, read from its index. */
export interface AccountFiles {
	file_count: number;
	total_bytes: number;
	earliest_renew_by: number | null;
	files_at_risk: number;
	risk_window_seconds: number;
	index_changed_at: number | null;
}

/** The sync status of the operator's own account. */
export interface AccountSync {
	linked: boolean;
	email: string | null;
	files: AccountFiles | null;
	read_at: number | null;
	error: string | null;
}

/** A step of setting the node up. */
export type OnboardingStep = 'speed_test' | 'account' | 'space';

/** What the newest speed test found, and whether it is enough. */
export interface OnboardingSpeedTest {
	upload_bits_per_second: number | null;
	download_bits_per_second: number | null;
	passed: boolean;
	message: string;
	measured_at: number;
}

/** Which setup steps are done. */
export interface OnboardingStatus {
	next_step: OnboardingStep | null;
	minimum_upload_bits_per_second: number;
	speed_test: OnboardingSpeedTest | null;
	account_email: string | null;
	space_chosen: boolean;
	offered_bytes: number | null;
}

/** The class a node that passed would likely reach, and what its space would earn. */
export interface OnboardingEstimate {
	upload_bits_per_second: number;
	class: NodeClass | null;
	required_uptime_permille: number | null;
	tokens_per_tb_month: number | null;
	offered_bytes: number | null;
	estimated_microtokens_per_month_if_full: number | null;
	assumptions: string;
	note: string;
}

/** The operator's NeoWorks email and password. */
export interface AccountSignIn {
	email: string;
	password: string;
}

/**
 * A request the node refused, or could not be asked. `message` is in words for
 * the person at the dashboard.
 */
export class ApiError extends Error {
	/** The HTTP status, or 0 when the node could not be reached at all. */
	readonly status: number;
	/** The seconds the node asks to wait before trying again, from `Retry-After`. */
	readonly retryAfterSeconds: number | null;

	constructor(status: number, message: string, retryAfterSeconds: number | null = null) {
		super(message);
		this.name = 'ApiError';
		this.status = status;
		this.retryAfterSeconds = retryAfterSeconds;
	}
}

/** What a request can say beyond its method and path. */
interface RequestOptions {
	body?: unknown;
	/**
	 * Whether a `401` means the session ended, and sends the person to the
	 * login page. Setup, login and the account sign-in set this to `false`,
	 * since for them `401` means a wrong code or password.
	 */
	signedOutOn401?: boolean;
}

/** The wait in a `Retry-After` header, which the node always gives in seconds. */
function readRetryAfter(response: Response): number | null {
	const header = response.headers.get('Retry-After');
	if (header === null) {
		return null;
	}
	const seconds = Number.parseInt(header, 10);
	if (Number.isNaN(seconds)) {
		return null;
	}
	return seconds;
}

/**
 * The `{ message }` of an error answer, or a plain sentence when it has none.
 * Some of the node's messages start in lower case ("wrong setup code"), so the
 * first letter is capitalised for the page.
 */
async function readErrorMessage(response: Response): Promise<string> {
	try {
		const answer = await response.json();
		if (typeof answer?.message === 'string' && answer.message !== '') {
			return answer.message.charAt(0).toUpperCase() + answer.message.slice(1);
		}
	} catch {
		// Not JSON, such as a proxy's error page. The status says enough.
	}
	return `The node answered with an error (${response.status}).`;
}

/** Sends the person to the login page and has every page ask for its session again. */
export async function goToLogin(): Promise<void> {
	await goto(resolve('/(auth)/login'), { invalidateAll: true });
}

/** Sends one request to the node and returns its JSON answer. */
async function request<T>(
	method: 'GET' | 'POST' | 'PUT',
	path: string,
	options: RequestOptions = {}
): Promise<T> {
	const { body, signedOutOn401 = true } = options;
	const headers: Record<string, string> = {};
	if (body !== undefined) {
		headers['Content-Type'] = 'application/json';
	}

	let response: Response;
	try {
		response = await fetch(path, {
			method,
			headers,
			body: body === undefined ? undefined : JSON.stringify(body),
			// The session cookie is `SameSite=Strict` and on the node's own origin.
			credentials: 'same-origin'
		});
	} catch {
		throw new ApiError(0, 'Could not reach the node. Is it running?');
	}

	if (response.ok) {
		if (response.status === 204) {
			return undefined as T;
		}
		return (await response.json()) as T;
	}

	const message = await readErrorMessage(response);
	const retryAfterSeconds = readRetryAfter(response);
	if (response.status === 401 && signedOutOn401) {
		await goToLogin();
	}
	throw new ApiError(response.status, message, retryAfterSeconds);
}

/** Whether setup is done and whether this browser is signed in. Needs no session. */
export function getSession(): Promise<SessionStatus> {
	return request('GET', '/api/session');
}

/** Exchanges the setup code from the node's log for a password, and signs in. */
export function setUp(setup: SetupRequest): Promise<SessionStatus> {
	return request('POST', '/api/setup', { body: setup, signedOutOn401: false });
}

/** Signs in with the password. */
export function logIn(login: LoginRequest): Promise<SessionStatus> {
	return request('POST', '/api/login', { body: login, signedOutOn401: false });
}

/** Ends this browser's session. */
export function logOut(): Promise<void> {
	return request('POST', '/api/logout', { signedOutOn401: false });
}

/** What the node stores and how long it has been up. */
export function getStatus(): Promise<NodeStatus> {
	return request('GET', '/api/status');
}

/** The space offered and what limits it. */
export function getSettings(): Promise<OperatorSettings> {
	return request('GET', '/api/settings');
}

/** Offers a new amount of space. The node answers `409` below what pieces take. */
export function updateSettings(update: SettingsUpdate): Promise<OperatorSettings> {
	return request('PUT', '/api/settings', { body: update });
}

/** What the coordinator says the node earned. `409` without a coordinator, `502` when it fails. */
export function getEarnings(): Promise<TokenEarnings> {
	return request('GET', '/api/earnings');
}

/** What the node's space would earn at its price. */
export function getReturns(): Promise<EstimatedReturns> {
	return request('GET', '/api/returns');
}

/** What the node stored, renewed and answered, in all and in each of the last 24 hours. */
export function getActivity(): Promise<NodeActivity> {
	return request('GET', '/api/activity');
}

/** What the operator's own account keeps in the mesh, as the node last read it. */
export function getAccountSync(): Promise<AccountSync> {
	return request('GET', '/api/account-sync');
}

/** Which setup steps are done, and which comes next. */
export function getOnboarding(): Promise<OnboardingStatus> {
	return request('GET', '/api/onboarding');
}

/** Measures the node's speed against its coordinator, which takes up to a minute or two. */
export function runSpeedTest(): Promise<OnboardingStatus> {
	return request('POST', '/api/onboarding/speed-test');
}

/** The class and earnings a node that passed would likely get, for the space it offers or `capacityBytes`. */
export function getOnboardingEstimate(capacityBytes?: number): Promise<OnboardingEstimate> {
	if (capacityBytes === undefined) {
		return request('GET', '/api/onboarding/estimate');
	}
	return request('GET', `/api/onboarding/estimate?capacity_bytes=${capacityBytes}`);
}

/** Links the node to the operator's NeoWorks account. `401` means a wrong email or password. */
export function signInToAccount(account: AccountSignIn): Promise<OnboardingStatus> {
	return request('POST', '/api/onboarding/account', { body: account, signedOutOn401: false });
}

/** Chooses the space to offer as a setup step. */
export function chooseSpace(update: SettingsUpdate): Promise<OnboardingStatus> {
	return request('PUT', '/api/onboarding/space', { body: update });
}
