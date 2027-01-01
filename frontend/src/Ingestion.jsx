import { Badge, Heading, Subheading, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from './components/ui/Data.jsx'
import { Button, Input, Select } from './components/ui/Controls.jsx'
import { Dialog, DialogTitle, DialogDescription, DialogBody, DialogActions } from './components/ui/Dialog.jsx'
import { useEffect, useRef, useState } from "react";
import { useAccess } from "./lib/access-context.jsx";
import {
  appendUniqueRecords,
  datasetLabel,
  filterSources,
  focusSpecification,
  formatRecordCount,
  importStatus,
  loadIngestionSources,
  loadSourceImports,
  processingProblem,
  sourceStatus,
  connectionFreshness,
  loadConnectionProfiles,
  createS3Source,
  testSourceConnection,
  syncSource,
  setSourceEnabled,
  pendingSourceScan,
  pollSourceScan,
  sourceFileName,
  formatSourceInterval,
  sourceAttention,
} from "./lib/ingestion.mjs";

function SafeProblem({ error }) {
  return error?.message ? <div className="space-y-1 rounded-lg border border-amber-200 bg-amber-50 p-3 text-sm text-amber-950">
    <p>{error.message}</p>
    {error.next_step ? <p><span className="font-medium">Next step: </span>{error.next_step}</p> : null}
  </div> : null;
}

function SetupField({ label, children }) {
  return <label className="block min-w-0 space-y-1.5"><span className="text-sm font-medium text-zinc-700">{label}</span>{children}</label>;
}

function S3SourceSetup({ onClose, onCreated }) {
  const [profiles, setProfiles] = useState(null);
  const [reload, setReload] = useState(0);
  const [form, setForm] = useState({ name: "", profile_id: "", bucket: "", prefix: "", poll_interval_seconds: "300", settle_delay_seconds: "60", expected_drop_interval_seconds: "", focus_version_declared: "", expected_dataset: "", strict_mode: false });
  const [error, setError] = useState("");
  const errorRef = useRef(null);
  const [saving, setSaving] = useState(false);
  useEffect(() => {
    if (error) {
      errorRef.current?.focus({ preventScroll: true });
      errorRef.current?.scrollIntoView({ block: "nearest" });
    }
  }, [error]);
  useEffect(() => {
    const controller = new AbortController();
    setError("");
    loadConnectionProfiles({ signal: controller.signal }).then((loaded) => {
      if (controller.signal.aborted) return;
      setProfiles(loaded);
      setForm((previous) => ({ ...previous, profile_id: previous.profile_id || loaded[0]?.id || "" }));
    }).catch((failure) => { if (!controller.signal.aborted) setError(failure.message); });
    return () => controller.abort();
  }, [reload]);
  const selectedProfile = profiles?.find((profile) => profile.id === form.profile_id);
  function field(name, value) { setForm((previous) => ({ ...previous, [name]: value })); }
  async function save(event) {
    event.preventDefault();
    setSaving(true);
    setError("");
    try {
      const prefix = form.prefix.trim();
      const source = await createS3Source({
        name: form.name.trim(), connector: "s3", enabled: true,
        config: {
          profile_id: form.profile_id, bucket: form.bucket.trim(), prefix: prefix && !prefix.endsWith("/") ? `${prefix}/` : prefix,
          poll_interval_seconds: Number(form.poll_interval_seconds), settle_delay_seconds: Number(form.settle_delay_seconds),
          expected_drop_interval_seconds: form.expected_drop_interval_seconds ? Number(form.expected_drop_interval_seconds) : null,
          strict_mode: form.strict_mode, focus_version_declared: form.focus_version_declared || null, expected_dataset: form.expected_dataset || null,
        },
      });
      onCreated(source);
    } catch (failure) { setError(failure.message); } finally { setSaving(false); }
  }
  return <Dialog open onClose={() => { if (!saving) onClose(); }} size="2xl">
    <DialogTitle>Add S3 source</DialogTitle>
    <DialogDescription>Connect a bucket where FOCUS™ exports arrive as new files. Storage access uses an operator-configured profile.</DialogDescription>
    <form onSubmit={save}>
      <DialogBody className="space-y-4">
        {error ? <div role="alert" ref={errorRef} tabIndex={-1} className="space-y-2 text-sm text-red-700"><p>{error}</p>{profiles === null ? <Button type="button" outline onClick={() => setReload((previous) => previous + 1)}>Retry profiles</Button> : null}</div> : null}
        {profiles === null && !error ? <p role="status" className="text-sm text-zinc-500">Loading storage profiles…</p> : profiles?.length === 0 ? <div className="space-y-2 rounded-lg bg-amber-50 p-4 text-sm text-amber-950">
          <p>No storage profiles are configured.</p><p>Ask the deployment operator to configure <code className="break-all">COSTTORCH_S3_CONNECTION_PROFILES</code>, then reopen source setup. Profiles contain the storage endpoint and server-side credentials.</p>
        </div> : profiles?.length ? <>
          <SetupField label="Source name"><Input aria-label="Source name" required maxLength={128} value={form.name} onChange={(event) => field("name", event.target.value)} placeholder="Cloud billing exports" /></SetupField>
          <SetupField label="Storage profile"><Select aria-label="Storage profile" value={form.profile_id} onChange={(event) => field("profile_id", event.target.value)}>{profiles.map((profile) => <option key={profile.id} value={profile.id}>{profile.label}</option>)}</Select></SetupField>
          {selectedProfile ? <p className="break-words text-xs text-zinc-500"><span className="break-all">{selectedProfile.endpoint}</span> · {selectedProfile.region} · Credentials remain on the server</p> : null}
          <div className="grid min-w-0 gap-4 sm:grid-cols-2">
            <SetupField label="Bucket"><Input aria-label="Bucket" required value={form.bucket} onChange={(event) => field("bucket", event.target.value)} placeholder="focus-exports" /></SetupField>
            <SetupField label="Folder prefix"><Input aria-label="Folder prefix" value={form.prefix} onChange={(event) => field("prefix", event.target.value)} placeholder="billing/focus/" /></SetupField>
          </div>
          <p className="text-xs text-zinc-500">Use a relative folder such as billing/focus/. A trailing slash is added when needed. Leave the prefix blank to check the whole bucket.</p>
          <SetupField label="Check for new files"><Select aria-label="Check for new files" value={form.poll_interval_seconds} onChange={(event) => field("poll_interval_seconds", event.target.value)}><option value="60">Every minute</option><option value="300">Every 5 minutes</option><option value="900">Every 15 minutes</option><option value="3600">Every hour</option></Select></SetupField>
          <details className="rounded-lg border border-zinc-200 p-3 text-sm">
            <summary className="font-medium text-zinc-700">Export expectations</summary>
            <div className="mt-4 space-y-4">
              <SetupField label="Expected file arrival"><Select aria-label="Expected file arrival" value={form.expected_drop_interval_seconds} onChange={(event) => field("expected_drop_interval_seconds", event.target.value)}><option value="">No expected cadence</option><option value="3600">At least hourly</option><option value="86400">At least daily</option><option value="604800">At least weekly</option></Select></SetupField>
              <p className="text-xs text-zinc-500">An expected cadence lets CostTorch flag overdue files. Checking the bucket more often does not mean the provider exports more often.</p>
              <SetupField label="FOCUS dataset"><Select aria-label="FOCUS dataset" value={form.expected_dataset} onChange={(event) => field("expected_dataset", event.target.value)}><option value="">Detect from each file</option><option value="cost_and_usage">Cost and Usage</option><option value="billing_period">Billing Period</option><option value="invoice_detail">Invoice Detail</option><option value="contract_commitment">Contract Commitment</option><option value="sku_price">SKU Price</option></Select></SetupField>
              <SetupField label="Declared FOCUS specification"><Select aria-label="Declared FOCUS specification" value={form.focus_version_declared} onChange={(event) => field("focus_version_declared", event.target.value)}><option value="">Not declared</option>{["1.0", "1.1", "1.2", "1.3", "1.4", "1.5"].map((version) => <option key={version} value={version}>FOCUS {version}</option>)}</Select></SetupField>
              <SetupField label="Wait after upload"><Select aria-label="Wait after upload" value={form.settle_delay_seconds} onChange={(event) => field("settle_delay_seconds", event.target.value)}><option value="60">1 minute</option><option value="300">5 minutes</option><option value="900">15 minutes</option></Select></SetupField>
              <label className="flex items-start gap-2 text-sm"><input type="checkbox" aria-label="Require mandatory FOCUS columns" checked={form.strict_mode} onChange={(event) => field("strict_mode", event.target.checked)} /><span>Require mandatory FOCUS columns</span></label>
            </div>
          </details>
          <p className="text-xs leading-5 text-zinc-500">Publish each delivery with a new object key. Cost and Usage files must have non-overlapping provider/account billing intervals. Replacing an imported object does not automatically correct existing data.</p>
        </> : null}
      </DialogBody>
      <DialogActions><Button type="button" outline onClick={onClose} disabled={saving}>Cancel</Button><Button type="submit" color="brand" disabled={saving || !profiles?.length || !form.name.trim() || !form.bucket.trim()}>{saving ? "Saving source…" : "Save source"}</Button></DialogActions>
    </form>
  </Dialog>;
}

function SourceConnection({ source, headingRef, canWrite, isWriter, managementAvailable, onUpdated, onScanQueued, refreshError, refreshing, scanWatch }) {
  const connection = source.connection;
  const [busy, setBusy] = useState(false);
  const [actionResult, setActionResult] = useState(null);
  const freshness = connectionFreshness(connection);
  const sync = source.latest_sync || connection?.latest_sync;
  async function act(kind) {
    const id = source.id;
    setBusy(true);
    setActionResult(null);
    try {
      if (kind === "test") {
        const result = await testSourceConnection(id);
        const evidence = result.status === "connected" ? result.object_read_access_verified === true ? "Bucket listing and object read access verified." : "Listing verified · object read not verified by this check." : null;
        setActionResult({ id, message: result.status === "connected" ? "Connection check succeeded." : "Connection check failed.", evidence, error: result.error });
        onUpdated(id, (previous) => ({ ...previous, connection: { ...previous.connection, last_checked_at: result.checked_at, last_connected_at: result.status === "connected" ? result.checked_at : previous.connection?.last_connected_at, last_connection_error: result.error, list_access_verified: result.list_access_verified, object_read_access_verified: result.object_read_access_verified } }));
      } else if (kind === "sync") {
        const result = await syncSource(id);
        setActionResult({ id, message: `File scan request accepted. Scan ${result.sync_id}.` });
        onScanQueued(id, result);
      } else {
        const updated = await setSourceEnabled(id, !connection.enabled);
        onUpdated(id, () => updated);
        setActionResult({ id, message: connection.enabled ? "Scheduled checks paused. A file already being processed can finish." : "Scheduled checks resumed." });
      }
    } catch (failure) { setActionResult({ id, message: failure.message, failed: true }); } finally { setBusy(false); }
  }
  return <section aria-label="Source connection" className="min-w-0 space-y-4 rounded-2xl border border-zinc-200 bg-surface p-4 sm:p-6">
    <Heading level={2} ref={headingRef} tabIndex={-1} className="break-words">{source.name} connection</Heading>
    {sourceAttention(source) ? <div className="space-y-1 rounded-lg border border-amber-200 bg-amber-50 p-3 text-sm text-amber-950"><p className="font-medium">{sourceAttention(source)}</p><p>Review import history for the affected files and next steps.</p></div> : null}
    {refreshing ? <p role="status" className="text-sm text-zinc-500">Refreshing connection details…</p> : null}
    {refreshError ? <p role="alert" className="rounded-lg bg-amber-50 p-3 text-sm text-amber-900">Couldn't refresh connection details — showing previous results. Refresh to retry.</p> : null}
    {scanWatch === "watching" ? <p role="status" className="text-sm text-zinc-500">Checking for recorded scan progress. Completion has not been recorded.</p> : scanWatch === "limit" ? <p role="status" className="text-sm text-zinc-500">Completion has not been recorded. Automatic refresh has paused; use Refresh to check again.</p> : null}
    {!connection ? <div className="space-y-2 text-sm text-zinc-600">{source.connector === "file" ? <><p>This source receives files through the CostTorch ingestion API or command line.</p><p>{isWriter && !managementAvailable ? "Recurring S3 source management is not enabled on this server." : "For recurring FOCUS file drops, a writer can add an S3 compatible source with a bucket and folder prefix."}</p></> : <p>Connection details are unavailable for this connector.</p>}</div> : <>
      <div className="flex flex-wrap items-center gap-2"><Badge color={connection.enabled ? "teal" : "zinc"}>{connection.enabled ? "Scheduled checks enabled" : "Scheduled checks paused"}</Badge><Badge color={connection.last_connection_error ? "amber" : connection.last_connected_at ? "teal" : "zinc"}>{connection.last_connection_error ? "Connection issue" : connection.last_connected_at ? "Last check succeeded" : "Not checked"}</Badge></div>
      <p className="text-xs text-zinc-500">{connection.list_access_verified ? "Listing verified" : "Listing not verified"} · {connection.object_read_access_verified === true ? "Object read access verified" : "Object read not verified by the latest check"}</p>
      <dl className="grid min-w-0 gap-4 text-sm sm:grid-cols-2">
        {[["Storage profile", connection.label || connection.profile_id], ["Storage endpoint", connection.endpoint], ["Bucket", connection.bucket], ["Folder prefix", connection.prefix || "Whole bucket"], ["Region", connection.region], ["Authentication", connection.auth_method === "workload_identity" ? "Workload identity" : connection.auth_method ? "Server-managed credentials" : "Not available"], ["Check interval", formatSourceInterval(connection.poll_interval_seconds)], ["Expected file arrival", connection.expected_drop_interval_seconds ? `At least every ${formatSourceInterval(connection.expected_drop_interval_seconds)}` : "No cadence specified"]].map(([label, value]) => <div key={label} className="min-w-0"><dt className="text-xs text-zinc-500">{label}</dt><dd className="mt-1 break-words">{value || "—"}</dd></div>)}
        <div><dt className="text-xs text-zinc-500">Last connection check</dt><dd className="mt-1"><DateLabel value={connection.last_checked_at} /></dd></div><div><dt className="text-xs text-zinc-500">Next scheduled check</dt><dd className="mt-1"><DateLabel value={connection.enabled ? connection.next_poll_at : null} /></dd></div>
      </dl>
      <SafeProblem error={connection.last_connection_error} />
      <div className="space-y-2 rounded-xl bg-zinc-50 p-4"><Subheading>File freshness</Subheading><Badge color={freshness.color}>{freshness.label}</Badge><p className="text-xs text-zinc-500">Last new file: <DateLabel value={connection.last_new_object_at} empty="None observed" /> · Last file imported: <DateLabel value={connection.last_imported_at} empty="None imported" /></p><p className="text-xs text-zinc-500">A connection check reports the storage operations it verified. File arrival and processing outcomes are shown separately.</p></div>
      {sync ? <div className="space-y-2 rounded-xl border border-zinc-200 p-4 text-sm"><Subheading>Latest file scan</Subheading><p className="break-words">{sync.status === "running" ? "Scan started; completion not yet recorded" : ["success", "completed"].includes(sync.status) ? "Scan completed" : ["partial_success", "partial"].includes(sync.status) ? "Scan completed with issues" : sync.status === "failed" ? "Scan failed" : sync.status === "queued" ? "Scan queued; completion not yet recorded" : sync.status.replaceAll("_", " ")} · <DateLabel value={sync.completed_at || sync.started_at} /></p><p className="break-words text-xs text-zinc-500">{formatRecordCount(sync.objects_found)} found · {formatRecordCount(sync.objects_imported)} imported · {formatRecordCount(sync.objects_skipped)} skipped · {formatRecordCount(sync.objects_failed)} failed</p><SafeProblem error={sync.processing_error || sync.error} /></div> : null}
      {canWrite ? <div className="flex flex-wrap gap-3"><Button outline disabled={busy} onClick={() => act("test")}>Test connection</Button><Button outline disabled={busy || (pendingSourceScan(source) && !(sync?.status === "queued" && sync.trigger === "scheduled" && !connection.enabled))} onClick={() => act("sync")}>Sync now</Button><Button outline disabled={busy} onClick={() => act("toggle")}>{connection.enabled ? "Pause scheduled checks" : "Resume scheduled checks"}</Button></div> : <p className="text-xs text-zinc-500">{!isWriter ? "Writer access is required to test, sync, or change this source." : managementAvailable ? "Your writer credentials do not manage this source." : "Recurring source management is not enabled on this server."}</p>}
      {actionResult?.id === source.id ? <div role={actionResult.failed ? "alert" : "status"} className="space-y-2 text-sm text-zinc-600"><p>{actionResult.message}</p>{actionResult.evidence ? <p>{actionResult.evidence}</p> : null}<SafeProblem error={actionResult.error} /></div> : null}
    </>}
  </section>;
}

function DateLabel({ value, empty = "—" }) {
  const date = value ? new Date(value) : null;
  return date && !Number.isNaN(date.getTime()) ? (
    <time dateTime={value}>{new Intl.DateTimeFormat("en-GB", { dateStyle: "medium", timeStyle: "short" }).format(date)}</time>
  ) : empty;
}

function Outcome({ run, showProblem = false }) {
  const status = importStatus(run?.status);
  const problem = showProblem ? processingProblem(run) : null;
  return (
    <div className="space-y-1">
      <div className="flex flex-wrap gap-1.5">
        <Badge color={status.color}>{status.label}</Badge>
        {run?.replayed ? <Badge color="zinc">Replay</Badge> : null}
      </div>
      {status.hint ? <p className="whitespace-normal text-xs text-zinc-500">{status.hint}</p> : null}
      {problem ? <p className="max-w-sm whitespace-normal text-xs text-red-700">{problem.message}</p> : null}
    </div>
  );
}

function SourceState({ status }) {
  const display = sourceStatus(status);
  return <Badge color={display.color}>{display.label}</Badge>;
}

function SourceAttention({ source }) {
  const label = sourceAttention(source);
  return label ? <p className="mt-2 whitespace-normal text-xs font-medium text-amber-800">{label}</p> : null;
}

function Specification({ run }) {
  const specification = focusSpecification(run);
  return (
    <div className="space-y-1 whitespace-normal">
      <p className={run?.focus_version_declared ? "font-medium" : "text-zinc-500"}>
        {specification.declared}{run?.focus_version_declared ? <span className="font-normal text-zinc-500"> · declared</span> : null}
      </p>
      {specification.hint ? <p className="text-xs text-zinc-500">{specification.hint}</p> : null}
    </div>
  );
}

function SourceAction({ source, selected, onSelect }) {
  return (
    <Button
      {...(selected ? { color: "teal" } : { outline: true })}
      aria-label={`View imports for ${source.name}`}
      aria-pressed={selected}
      onClick={() => onSelect(source)}
    >
      {selected ? "Viewing imports" : "View imports"}
    </Button>
  );
}

function SourceList({ sources, selectedId, onSelect }) {
  return (
    <>
      <div className="hidden lg:block">
        <Table aria-label="Ingestion sources">
          <TableHead>
            <TableRow>
              {["Source", "Source status", "Latest import", "Records imported", "FOCUS specification", ""].map((heading) => (
                <TableHeader key={heading} scope="col">{heading || <span className="sr-only">Import history</span>}</TableHeader>
              ))}
            </TableRow>
          </TableHead>
          <TableBody>
            {sources.map((source) => (
              <TableRow key={source.id} className={source.id === selectedId ? "bg-brand-50/60" : undefined}>
                <TableCell className="max-w-xs whitespace-normal break-words">
                  <p className="font-medium">{source.name}</p>
                  <p className="text-xs text-zinc-500">{source.connector === "file" ? "File" : source.connector}</p>
                  <SourceAttention source={source} />
                </TableCell>
                <TableCell><SourceState status={source.status} /></TableCell>
                <TableCell>
                  <Outcome run={source.last_import} showProblem />
                  {source.last_import ? <p className="mt-1 text-xs text-zinc-500"><DateLabel value={source.last_import.completed_at || source.last_import.started_at || source.last_import.created_at} /></p> : null}
                </TableCell>
                <TableCell className="tabular-nums">
                  <p className="font-medium">{formatRecordCount(source.records_ingested)}</p>
                  <p className="text-xs text-zinc-500">{formatRecordCount(source.import_count)} imports</p>
                  {source.last_import ? <p className="text-xs text-zinc-500">Latest: {formatRecordCount(source.last_import.records_ingested)}</p> : null}
                </TableCell>
                <TableCell><Specification run={source.last_import} /></TableCell>
                <TableCell><SourceAction source={source} selected={source.id === selectedId} onSelect={onSelect} /></TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </div>
      <div className="grid gap-3 lg:hidden">
        {sources.map((source) => (
          <article key={source.id} className={`min-w-0 rounded-xl border p-4 ${source.id === selectedId ? "border-brand-300 bg-brand-50/50" : "border-zinc-200"}`}>
            <div className="flex flex-wrap items-start justify-between gap-2">
              <div className="min-w-0 flex-1">
                <h3 className="break-words font-semibold">{source.name}</h3>
                <p className="mt-1 text-xs text-zinc-500">{source.connector === "file" ? "File" : source.connector} · {formatRecordCount(source.import_count)} imports</p>
                <SourceAttention source={source} />
              </div>
              <SourceState status={source.status} />
            </div>
            <dl className="mt-4 grid grid-cols-2 gap-x-4 gap-y-3 text-sm">
              <div className="min-w-0"><dt className="text-xs text-zinc-500">Latest import</dt><dd className="mt-1"><Outcome run={source.last_import} showProblem /></dd></div>
              <div className="min-w-0"><dt className="text-xs text-zinc-500">Imported in latest run</dt><dd className="mt-1 break-words font-medium tabular-nums">{formatRecordCount(source.last_import?.records_ingested)}</dd></div>
              <div className="min-w-0"><dt className="text-xs text-zinc-500">Total records imported</dt><dd className="mt-1 break-words font-medium tabular-nums">{formatRecordCount(source.records_ingested)}</dd></div>
              <div className="min-w-0"><dt className="text-xs text-zinc-500">FOCUS specification</dt><dd className="mt-1"><Specification run={source.last_import} /></dd></div>
              {source.last_import ? <div className="col-span-2"><dt className="text-xs text-zinc-500">Latest import time</dt><dd className="mt-1"><DateLabel value={source.last_import.completed_at || source.last_import.started_at || source.last_import.created_at} /></dd></div> : null}
            </dl>
            <div className="mt-4"><SourceAction source={source} selected={source.id === selectedId} onSelect={onSelect} /></div>
          </article>
        ))}
      </div>
    </>
  );
}

function ImportDetails({ run }) {
  const problem = processingProblem(run);
  return (
    <details className="mt-2 text-xs">
      <summary aria-label={`Details for import ${run.id}`} className="text-brand-700">Import details</summary>
      {problem ? <div className="mt-3 space-y-2 rounded-lg border border-amber-200 bg-amber-50 p-3 whitespace-normal text-amber-950">
        <p className="font-medium">Processing issue</p>
        <p>{problem.message}</p>
        <p><span className="font-medium">Next step: </span>{problem.next_step}</p>
        <p className="break-words text-xs text-amber-800">Error code: {problem.code}</p>
      </div> : null}
      <dl className="mt-2 grid min-w-0 gap-2 whitespace-normal text-zinc-500">
        {[
          ["Records found", formatRecordCount(run.records_total)],
          ["Reused / deduplicated", formatRecordCount(run.records_deduped)],
          ["Records replaced", formatRecordCount(run.records_replaced)],
          ["Active data", run.active === true ? "Active" : run.active === false ? "Inactive" : "Not tracked"],
          ["Import ID", run.id],
          ...(run.object_key ? [["Object key", run.object_key]] : []),
          ...(run.source_object_id ? [["Source object ID", run.source_object_id]] : []),
          ...(run.sync_run_id ? [["File scan ID", run.sync_run_id]] : []),
          ...(run.delivery_id ? [["Delivery ID", run.delivery_id]] : []),
        ].map(([label, value]) => (
          <div key={label} className="flex flex-wrap gap-x-2"><dt>{label}:</dt><dd className="break-all tabular-nums">{value}</dd></div>
        ))}
        <div><dt>Started:</dt><dd><DateLabel value={run.started_at} /></dd></div>
        <div><dt>Completed:</dt><dd><DateLabel value={run.completed_at} /></dd></div>
      </dl>
      {run.replayed ? <p className="mt-2 whitespace-normal text-zinc-500">A replay reuses the delivery and adds no records.</p> : null}
    </details>
  );
}

function ImportList({ imports }) {
  return (
    <>
      <div className="hidden md:block">
        <Table aria-label="Source import history">
          <TableHead>
            <TableRow>{["Import time", "Dataset", "Outcome", "Imported", "Rejected", "FOCUS specification"].map((heading) => <TableHeader key={heading} scope="col">{heading}</TableHeader>)}</TableRow>
          </TableHead>
          <TableBody>
            {imports.map((run) => (
              <TableRow key={run.id}>
                <TableCell><DateLabel value={run.created_at} />{sourceFileName(run) ? <p className="mt-1 max-w-56 truncate text-xs text-zinc-500" title={run.object_key}>{sourceFileName(run)}</p> : null}<ImportDetails run={run} /></TableCell>
                <TableCell className="whitespace-normal">{datasetLabel(run.dataset)}</TableCell>
                <TableCell><Outcome run={run} /></TableCell>
                <TableCell className="font-medium tabular-nums">{formatRecordCount(run.records_ingested)}</TableCell>
                <TableCell className="tabular-nums">{formatRecordCount(run.records_rejected)}</TableCell>
                <TableCell><Specification run={run} /></TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </div>
      <div className="space-y-3 md:hidden">
        {imports.map((run) => (
          <article key={run.id} className="min-w-0 rounded-xl border border-zinc-200 p-4 text-sm">
            <div className="flex flex-wrap items-start justify-between gap-2">
              <div className="min-w-0"><h3 className="font-medium">{datasetLabel(run.dataset)}</h3><p className="mt-1 text-xs text-zinc-500"><DateLabel value={run.created_at} /></p>{sourceFileName(run) ? <p className="mt-1 break-words text-xs text-zinc-500">{sourceFileName(run)}</p> : null}</div>
              <Outcome run={run} />
            </div>
            <dl className="mt-4 grid grid-cols-2 gap-3">
              <div className="min-w-0"><dt className="text-xs text-zinc-500">Imported</dt><dd className="mt-1 break-words font-semibold tabular-nums">{formatRecordCount(run.records_ingested)}</dd></div>
              <div className="min-w-0"><dt className="text-xs text-zinc-500">Rejected</dt><dd className="mt-1 break-words tabular-nums">{formatRecordCount(run.records_rejected)}</dd></div>
              <div className="col-span-2"><dt className="text-xs text-zinc-500">FOCUS specification</dt><dd className="mt-1"><Specification run={run} /></dd></div>
            </dl>
            <ImportDetails run={run} />
          </article>
        ))}
      </div>
    </>
  );
}

export function Ingestion() {
  const access = useAccess();
  const managementAvailable = access.can_manage_ingestion_sources === true;
  const canManageSources = access.can_write && managementAvailable;
  const [setupOpen, setSetupOpen] = useState(false);
  const [sources, setSources] = useState(null);
  const [sourceRequest, setSourceRequest] = useState({ after: "0", sequence: 0 });
  const [nextAfter, setNextAfter] = useState(null);
  const [sourcesLoading, setSourcesLoading] = useState(true);
  const [sourcesError, setSourcesError] = useState("");
  const [search, setSearch] = useState("");
  const [selectedSource, setSelectedSource] = useState(null);
  const [metadataRequest, setMetadataRequest] = useState({ id: null, sequence: 0 });
  const [metadataLoading, setMetadataLoading] = useState(false);
  const [metadataError, setMetadataError] = useState("");
  const [scanWatch, setScanWatch] = useState(null);
  const [imports, setImports] = useState(null);
  const [importRequest, setImportRequest] = useState({ before: "0", sequence: 0 });
  const [nextBefore, setNextBefore] = useState(null);
  const [importsLoading, setImportsLoading] = useState(false);
  const [importsError, setImportsError] = useState("");
  const historyHeading = useRef(null);
  const connectionHeading = useRef(null);
  const historyGeneration = useRef(0);
  const selectedSourceId = useRef(null);

  useEffect(() => {
    const controller = new AbortController();
    let live = true;
    setSourcesLoading(true);
    setSourcesError("");
    loadIngestionSources({ after: sourceRequest.after, signal: controller.signal })
      .then((page) => {
        if (!live) return;
        setSources((previous) => sourceRequest.after === "0" ? page.sources : appendUniqueRecords(previous || [], page.sources));
        setNextAfter(page.next_after);
        setSelectedSource((previous) => previous ? page.sources.find((source) => source.id === previous.id) || previous : null);
      })
      .catch((error) => { if (live && error.name !== "AbortError") setSourcesError(error.message); })
      .finally(() => { if (live) setSourcesLoading(false); });
    return () => { live = false; controller.abort(); };
  }, [sourceRequest]);

  useEffect(() => {
    if (!selectedSource) return;
    const controller = new AbortController();
    const generation = ++historyGeneration.current;
    let live = true;
    setImportsLoading(true);
    setImportsError("");
    loadSourceImports(selectedSource.id, { before: importRequest.before, signal: controller.signal })
      .then((page) => {
        if (!live || generation !== historyGeneration.current) return;
        setImports((previous) => importRequest.before === "0" ? page.imports : appendUniqueRecords(previous || [], page.imports));
        setNextBefore(page.next_before);
      })
      .catch((error) => { if (live && generation === historyGeneration.current && error.name !== "AbortError") setImportsError(error.message); })
      .finally(() => { if (live && generation === historyGeneration.current) setImportsLoading(false); });
    return () => { live = false; controller.abort(); };
  }, [selectedSource?.id, importRequest]);

  useEffect(() => {
    if (!selectedSource || metadataRequest.id !== selectedSource.id) return;
    const controller = new AbortController();
    let live = true;
    const id = selectedSource.id;
    setMetadataLoading(true);
    setMetadataError("");
    setScanWatch(metadataRequest.watch ? { id, state: "watching" } : null);
    let followed = metadataRequest.watch;
    const received = (fresh) => {
      if (!live) return;
      updateSource(id, () => fresh);
      setMetadataLoading(false);
      setMetadataError("");
      if (pendingSourceScan(fresh)) {
        followed = true;
        setScanWatch({ id, state: "watching" });
      }
    };
    const request = pollSourceScan(id, { signal: controller.signal, onUpdate: received });
    request.then((result) => {
      if (!live) return;
      setScanWatch(result.reason === "limit" ? { id, state: "limit" } : null);
      if (followed && result.reason === "completed") setImportRequest((previous) => ({ before: "0", sequence: previous.sequence + 1 }));
    })
      .catch((error) => { if (live && error.name !== "AbortError") { setMetadataError(error.message); setScanWatch(null); } })
      .finally(() => { if (live) setMetadataLoading(false); });
    return () => { live = false; controller.abort(); };
  }, [selectedSource?.id, metadataRequest]);

  function selectSource(source) {
    if (source.id === selectedSource?.id) {
      (connectionHeading.current || historyHeading.current)?.focus();
      return;
    }
    historyGeneration.current += 1;
    selectedSourceId.current = source.id;
    setSelectedSource(source);
    setMetadataLoading(false);
    setMetadataError("");
    setScanWatch(null);
    setMetadataRequest((previous) => ({ id: pendingSourceScan(source) ? source.id : null, watch: pendingSourceScan(source), sequence: previous.sequence + 1 }));
    setImports(null);
    setImportsError("");
    setNextBefore(null);
    setImportRequest((previous) => ({ before: "0", sequence: previous.sequence + 1 }));
    requestAnimationFrame(() => (connectionHeading.current || historyHeading.current)?.focus());
  }

  function updateSource(id, update) {
    setSources((previous) => previous?.map((source) => source.id === id ? update(source) : source));
    setSelectedSource((previous) => previous?.id === id ? update(previous) : previous);
  }

  function sourceCreated(source) {
    setSetupOpen(false);
    setSources((previous) => appendUniqueRecords(previous || [], [source]));
    selectSource(source);
  }

  function scanQueued(id, result) {
    updateSource(id, (previous) => ({ ...previous, latest_sync: { ...(previous.latest_sync?.id === result.sync_id ? previous.latest_sync : { started_at: null, completed_at: null, objects_found: null, objects_imported: null, objects_skipped: null, objects_failed: null, processing_error: null }), id: result.sync_id, status: result.status, trigger: result.status === "queued" ? "manual" : previous.latest_sync?.trigger || "manual" } }));
    if (selectedSourceId.current === id) setMetadataRequest((previous) => ({ id, watch: true, sequence: previous.sequence + 1 }));
  }

  function refresh() {
    setSourceRequest((previous) => ({ after: "0", sequence: previous.sequence + 1 }));
    setImportRequest((previous) => ({ before: "0", sequence: previous.sequence + 1 }));
    if (selectedSource) setMetadataRequest((previous) => ({ id: selectedSource.id, watch: pendingSourceScan(selectedSource), sequence: previous.sequence + 1 }));
  }

  const visibleSources = filterSources(sources || [], search);
  return (
    <div className="min-w-0 space-y-6">
      <div className="flex flex-wrap items-start justify-between gap-4">
        <div>
          <Heading>Ingestion</Heading>
        </div>
        <div className="flex flex-wrap gap-3">{canManageSources ? <Button color="brand" onClick={() => setSetupOpen(true)}>Add source</Button> : null}<Button outline onClick={refresh} disabled={sourcesLoading || importsLoading || metadataLoading}>Refresh</Button></div>
      </div>

      <section aria-labelledby="ingestion-sources-heading" aria-busy={sourcesLoading} className="min-w-0 rounded-2xl border border-zinc-200 bg-surface p-4 sm:p-6">
        <div className="flex flex-wrap items-end justify-between gap-4">
          <div>
            <Subheading id="ingestion-sources-heading">Data sources</Subheading>
          </div>
          <div className="w-full min-w-0 sm:w-72">
            <label htmlFor="ingestion-source-search" className="mb-1 block text-xs font-medium text-zinc-600">Search sources</label>
            <Input id="ingestion-source-search" aria-label="Search sources" type="search" placeholder="Name, status, or FOCUS version" value={search} onChange={(event) => setSearch(event.target.value)} />
          </div>
        </div>
        <div aria-live="polite" className="mt-4 space-y-3">
          {sourcesLoading ? <p role="status" className="text-sm text-zinc-500">{sources ? "Refreshing sources…" : "Loading sources…"}</p> : null}
          {sourcesError ? <div role="alert" className="flex flex-wrap items-center gap-3 rounded-lg bg-amber-50 p-3 text-sm text-amber-900"><p>{sources ? "Couldn't refresh sources — showing previous results." : sourcesError}</p><Button outline onClick={() => setSourceRequest((previous) => ({ ...previous, sequence: previous.sequence + 1 }))} disabled={sourcesLoading}>Retry sources</Button></div> : null}
          {sources && !sources.length ? <p className="rounded-xl border border-dashed border-zinc-200 p-6 text-sm text-zinc-500">No data sources yet. {canManageSources ? "Add an S3 source to check a bucket for recurring FOCUS exports." : access.can_write ? "Sources appear when a FOCUS export is imported through the API or command line." : "A writer can connect an S3 bucket for recurring FOCUS exports. Sources also appear when a file is imported."}</p> : sources && !visibleSources.length ? <div className="space-y-3 py-6"><p className="text-sm text-zinc-500">No sources match your search.</p><Button outline onClick={() => setSearch("")}>Clear search</Button></div> : null}
          {visibleSources.length ? <SourceList sources={visibleSources} selectedId={selectedSource?.id} onSelect={selectSource} /> : null}
        </div>
        {sources?.length ? <div className="mt-4 flex flex-wrap items-center justify-between gap-3"><p className="text-xs text-zinc-500">{visibleSources.length} of {sources.length} loaded sources{nextAfter && search ? ". Load more sources to widen the search." : ""}</p>{nextAfter ? <Button outline onClick={() => setSourceRequest((previous) => ({ after: nextAfter, sequence: previous.sequence + 1 }))} disabled={sourcesLoading}>Load more sources</Button> : null}</div> : null}
      </section>

      {selectedSource ? <SourceConnection source={selectedSource} headingRef={connectionHeading} canWrite={canManageSources && selectedSource.can_manage_source !== false} isWriter={access.can_write} managementAvailable={managementAvailable} onUpdated={updateSource} onScanQueued={scanQueued} refreshError={metadataError} refreshing={metadataLoading} scanWatch={scanWatch?.id === selectedSource.id ? scanWatch.state : null} /> : null}

      <section aria-label="Import history" aria-busy={importsLoading} className="min-w-0 rounded-2xl border border-zinc-200 bg-surface p-4 sm:p-6">
        <Heading level={2} ref={historyHeading} tabIndex={-1} className="break-words">{selectedSource ? `${selectedSource.name} imports` : "Import history"}</Heading>
        {selectedSource ? <p className="mt-1 text-xs text-zinc-500">Recorded attempts, newest first. Open import details for all record counts.</p> : <p className="mt-3 text-sm text-zinc-500">Select a source to review its imports.</p>}
        <div aria-live="polite" className="mt-4 space-y-3">
          {importsLoading ? <p role="status" className="text-sm text-zinc-500">{imports ? "Refreshing imports…" : "Loading imports…"}</p> : null}
          {importsError ? <div role="alert" className="flex flex-wrap items-center gap-3 rounded-lg bg-amber-50 p-3 text-sm text-amber-900"><p>{imports ? "Couldn't refresh imports — showing previous results." : importsError}</p><Button outline onClick={() => setImportRequest((previous) => ({ ...previous, sequence: previous.sequence + 1 }))} disabled={importsLoading}>Retry imports</Button></div> : null}
          {imports && !imports.length ? <p className="py-6 text-sm text-zinc-500">No recorded imports for this source.</p> : null}
          {imports?.length ? <ImportList imports={imports} /> : null}
        </div>
        {nextBefore ? <div className="mt-4 flex justify-end"><Button outline onClick={() => setImportRequest((previous) => ({ before: nextBefore, sequence: previous.sequence + 1 }))} disabled={importsLoading}>Load older imports</Button></div> : null}
      </section>

      <details className="rounded-xl border border-zinc-200 px-4 py-3 text-xs text-zinc-500">
        <summary className="font-medium text-zinc-600">About this import history</summary>
        <div className="mt-3 max-w-3xl space-y-2 leading-5">
          <p>History includes retained Cost and Usage deliveries and attempts recorded since tracking began. Earlier imports of other datasets, failed attempts, and replays may be missing. A dash means a count was not recorded. Imported counts include Billing Period updates and records later replaced.</p>
          <p>Declared FOCUS™ versions come from export metadata. Header hints are estimates of the version suggested by the fields. A successful import does not establish provider semantic correctness. <a className="underline" href="https://docs.costtorch.dev/reference/focus-validation.html" target="_blank" rel="noreferrer">Validation limits</a></p>
        </div>
      </details>
      {setupOpen && canManageSources ? <S3SourceSetup onClose={() => setSetupOpen(false)} onCreated={sourceCreated} /> : null}
    </div>
  );
}
