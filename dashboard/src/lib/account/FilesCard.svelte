<script lang="ts">
	/**
	 * What the operator's account keeps in the mesh, from the node's last read
	 * of the account's index. The node only reads, so this is status and
	 * nothing here changes the account.
	 */
	import type { AccountFiles } from '../api.ts';
	import {
		formatBytes,
		formatCount,
		formatDateTime,
		formatRelative,
		formatSpan
	} from '../format.ts';

	let { files, readAt }: { files: AccountFiles; readAt: number | null } = $props();

	let nowSeconds = Math.floor(Date.now() / 1000);

	/** A moment as the date and, in brackets, how long ago or far off it is. */
	function describeMoment(unixSeconds: number): string {
		return `${formatDateTime(unixSeconds)} (${formatRelative(unixSeconds, nowSeconds)})`;
	}
</script>

<section class="card" aria-labelledby="files-heading">
	<h2 id="files-heading">Files in the mesh</h2>

	<dl class="facts">
		<div>
			<dt>Files</dt>
			<dd>{formatCount(files.file_count)}</dd>
		</div>
		<div>
			<dt>Total size</dt>
			<dd>{formatBytes(files.total_bytes)}</dd>
		</div>
		<div>
			<dt>Earliest renewal due</dt>
			<dd>
				{files.earliest_renew_by === null ? 'No files' : describeMoment(files.earliest_renew_by)}
			</dd>
		</div>
		<div>
			<dt>Files at risk</dt>
			<dd class:at-risk={files.files_at_risk > 0}>{formatCount(files.files_at_risk)}</dd>
		</div>
		<div>
			<dt>Index last changed</dt>
			<dd>
				{files.index_changed_at === null
					? 'Nothing saved yet'
					: describeMoment(files.index_changed_at)}
			</dd>
		</div>
		<div>
			<dt>Node last read it</dt>
			<dd>{readAt === null ? 'Not yet' : describeMoment(readAt)}</dd>
		</div>
	</dl>

	<p class="muted small">
		A file is at risk when its renewal date is within {formatSpan(files.risk_window_seconds)} or has
		passed. A file nobody renews is deleted by the nodes once its leases end. Dates come from the
		clock of the device that saved or renewed the file.
	</p>
</section>

<style>
	.at-risk {
		color: var(--warning);
	}
</style>
