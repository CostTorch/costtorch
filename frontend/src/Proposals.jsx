import { Button, Input, Textarea, Select } from './components/ui/Controls.jsx'
import { Badge, Heading } from './components/ui/Data.jsx'
import { useCallback, useEffect, useRef, useState } from "react";
import { Link, useNavigate, useParams } from "react-router-dom";
import { DimensionTabs } from "./components/DimensionTabs.jsx";
import { Assistant } from "./components/proposals/AssistantPanel.jsx";
import { ProposalRule } from "./components/proposals/ProposalRuleEditor.jsx";
import { ResultTable, SavedChartResult } from "./components/proposals/SavedChartResult.jsx";
import { useAccess } from "./lib/access-context.jsx";
import {
  proposalApi,
  proposalStatus,
  evidenceIsCurrent,
  bucketChanges,
  shouldAutoValidate,
  proposalFailure,
  proposalChanges,
  unassignedPercentage,
} from "./lib/proposals.mjs";
export { SavedChartResult };

function AgentDraftGuide() {
  return (
    <details className="rounded-lg border border-zinc-200 px-4 py-3">
      <summary className="text-sm font-medium">Work with your agent</summary>
      <p className="mt-2 text-sm text-zinc-600">
        Ask your connected agent to stage dimension rules and preview costs.
        You or an agent with publisher access can validate and promote the draft.
      </p>
      <p className="text-xs text-zinc-500">
        Drafts are shared with your organization. Promotion publishes the
        dimensions and associated charts for everyone.
      </p>
    </details>
  );
}

export function DimensionDrafts() {
  const [items, setItems] = useState([]);
  const [error, setError] = useState("");
  const [loading, setLoading] = useState(true);
  const access = useAccess();
  useEffect(() => {
    let live = true;
    let refreshing = false;
    async function refresh() {
      if (refreshing) return;
      refreshing = true;
      try {
        const records = await proposalApi("/change-sets?status=draft");
        if (live) {
          setItems(records.filter((item) => item.status === "draft"));
          setError("");
        }
      } catch (e) {
        if (live) setError(e.message);
      } finally {
        refreshing = false;
        if (live) setLoading(false);
      }
    }
    refresh();
    const timer = setInterval(refresh, 2000);
    return () => {
      live = false;
      clearInterval(timer);
    };
  }, []);
  return (
    <div className="space-y-6">
      <div className="flex flex-wrap justify-between gap-3">
        <div>
          <Heading>Dimensions</Heading>
        </div>
        {access.can_edit ? (
          <Button outline href="/dimensions?create=grouping">
            New dimension
          </Button>
        ) : null}
      </div>
      <DimensionTabs />
      <AgentDraftGuide />
      <div>
        <h2 className="font-semibold">Active drafts</h2>
      </div>
      {error ? <p role="alert">{error}</p> : null}
      {loading ? <p role="status">Loading drafts…</p> : null}
      <div className="grid gap-3">
        {items.map((item) => (
          <Link
            className="rounded-xl border border-zinc-200 bg-surface p-5 hover:border-brand-500"
            key={item.id}
            to={`/dimensions/drafts/${item.id}`}
          >
            <div className="flex flex-wrap justify-between gap-3">
              <h2 className="font-semibold">{item.title}</h2>
              <Badge color="zinc">{proposalStatus(item)}</Badge>
            </div>
            <p className="mt-2 text-xs text-zinc-500">
              Revision {item.revision} · {item.updated_by}
            </p>
          </Link>
        ))}
        {!loading && !items.length && !error ? (
          <p className="rounded-xl border border-dashed p-8 text-center text-sm text-zinc-500">
            No active drafts. Ask your connected agent to stage a dimension, or
            start with New dimension.
          </p>
        ) : null}
      </div>
    </div>
  );
}
export function DimensionDraftWorkspace() {
  const { id } = useParams();
  const access = useAccess();
  const [record, setRecord] = useState(null);
  const [draft, setDraft] = useState(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState("");
  const [tab, setTab] = useState("results");
  const [advanced, setAdvanced] = useState("");
  const [conflict, setConflict] = useState(false);
  const [automatic, setAutomatic] = useState(true);
  const [saveFailure, setSaveFailure] = useState(null);
  const [syncError, setSyncError] = useState("");
  const [fields, setFields] = useState([]);
  const [navigationBlocked, setNavigationBlocked] = useState(false);
  const saving = useRef(false);
  const navigationPending = useRef(false);
  const accept = useCallback((r) => {
    setRecord(r);
    setDraft(r.proposal);
    setAdvanced(JSON.stringify(r.proposal, null, 2));
    setConflict(false);
    setSaveFailure(null);
    setNavigationBlocked(false);
    setError("");
  }, []);
  useEffect(() => {
    let live = true;
    proposalApi("/schema")
      .then((schema) => {
        if (live)
          setFields([
            ...(schema.columns || []).map((c) => c.name),
            ...(schema.tag_keys || []).map((key) => `tag:${key}`),
          ]);
      })
      .catch(() => {});
    return () => {
      live = false;
    };
  }, []);
  useEffect(() => {
    let live = true;
    proposalApi(`/change-sets/${id}`)
      .then((r) => {
        if (live) accept(r);
      })
      .catch((e) => {
        if (live) setError(e.message);
      });
    return () => {
      live = false;
    };
  }, [id, accept]);
  const dirty = Boolean(
    record &&
    draft &&
    JSON.stringify(record.proposal) !== JSON.stringify(draft),
  );
  const advancedDirty = Boolean(draft && advanced !== JSON.stringify(draft, null, 2));
  const status = proposalStatus(record, dirty || advancedDirty);
  const editable = access.can_edit && record?.status === "draft";
  navigationPending.current = dirty || advancedDirty || Boolean(saveFailure);
  // Capture before React Router handles links, including navigation outside this workspace.
  useEffect(() => {
    const guardNavigation = (e) => {
      if (!navigationPending.current && !saving.current) return;
      if (
        e.defaultPrevented ||
        e.button !== 0 ||
        e.altKey ||
        e.ctrlKey ||
        e.metaKey ||
        e.shiftKey
      )
        return;
      const anchor =
        e.target instanceof Element ? e.target.closest("a[href]") : null;
      if (
        !anchor ||
        anchor.hasAttribute("download") ||
        (anchor.target && anchor.target !== "_self")
      )
        return;
      const destination = new URL(anchor.href, window.location.href);
      if (destination.origin !== window.location.origin) return;
      if (
        destination.pathname === window.location.pathname &&
        destination.search === window.location.search
      )
        return;
      e.preventDefault();
      e.stopPropagation();
      setNavigationBlocked(true);
    };
    document.addEventListener("click", guardNavigation, true);
    return () => document.removeEventListener("click", guardNavigation, true);
  }, []);
  useEffect(() => {
    if (!dirty && !advancedDirty && !saving.current && !saveFailure) setNavigationBlocked(false);
  }, [dirty, advancedDirty, busy, saveFailure]);
  // Poll status without replacing local edits. An external edit requires an explicit reload/merge.
  useEffect(() => {
    if (!record) return;
    let live = true;
    const timer = setInterval(async () => {
      // Reading a running job also repairs expired jobs left by a restarted server.
      try {
        if (record.validation?.status === "running")
          await proposalApi(`/validation-runs/${record.validation.id}`);
      } catch (e) {
        if (live) setSyncError(e.message);
      }
      return proposalApi(`/change-sets/${id}`)
        .then((r) => {
          if (!live || saving.current) return;
          setSyncError("");
          if (r.revision !== record.revision || r.status !== record.status) {
            setConflict(true);
            return;
          }
          setRecord(r);
        })
        .catch((e) => {
          if (live) setSyncError(e.message);
        });
    }, 2000);
    return () => {
      live = false;
      clearInterval(timer);
    };
  }, [
    id,
    record?.revision,
    record?.status,
    record?.validation?.id,
    record?.validation?.status,
  ]);
  useEffect(() => {
    if (
      !editable ||
      !dirty ||
      conflict ||
      saving.current ||
      busy ||
      saveFailure?.candidate === JSON.stringify(draft)
    )
      return;
    const timer = setTimeout(async () => {
      saving.current = true;
      setBusy("Saving draft");
      const candidate = draft;
      try {
        const r = await proposalApi(`/change-sets/${id}`, {
          expected_revision: record.revision,
          proposal: candidate,
        });
        setRecord(r);
        setDraft((current) =>
          JSON.stringify(current) === JSON.stringify(candidate)
            ? r.proposal
            : current,
        );
        setError("");
        setSaveFailure(null);
      } catch (e) {
        const failure = proposalFailure(e);
        setSaveFailure({ ...failure, candidate: JSON.stringify(candidate) });
        if (failure.kind === "conflict") setConflict(true);
      } finally {
        saving.current = false;
        setBusy("");
      }
    }, 700);
    return () => clearTimeout(timer);
  }, [draft, dirty, editable, conflict, record?.revision, busy, saveFailure]);
  useEffect(() => {
    if (
      !automatic ||
      !editable ||
      dirty ||
      conflict ||
      busy ||
      !shouldAutoValidate(record)
    )
      return;
    const timer = setTimeout(
      () =>
        act("Validating", () =>
          proposalApi(`/change-sets/${id}/validate`, {
            expected_revision: record.revision,
          }),
        ),
      900,
    );
    return () => clearTimeout(timer);
  }, [
    automatic,
    editable,
    dirty,
    conflict,
    busy,
    record?.revision,
    record?.data_revision,
    record?.validation?.revision,
    record?.validation?.data_revision,
    record?.validation?.engine_version,
    record?.validation_engine_version,
    record?.validation?.status,
  ]);
  useEffect(() => {
    const warn = (e) => {
      if (dirty || advancedDirty || saving.current) {
        e.preventDefault();
        e.returnValue = "";
      }
    };
    window.addEventListener("beforeunload", warn);
    return () => window.removeEventListener("beforeunload", warn);
  }, [dirty, advancedDirty]);
  async function act(label, fn) {
    setBusy(label);
    setError("");
    try {
      await fn();
      const r = await proposalApi(`/change-sets/${id}`);
      setRecord(r);
      return r;
    } catch (e) {
      setError(e.message);
      return null;
    } finally {
      setBusy("");
    }
  }
  function change(fn) {
    if (advancedDirty) {
      setError("Use definition or discard your JSON edits before editing these fields.");
      return;
    }
    setSaveFailure(null);
    setDraft((p) => {
      const next = fn(structuredClone(p));
      setAdvanced(JSON.stringify(next, null, 2));
      return next;
    });
  }
  if (!record || !draft)
    return <p role="status">{error || "Loading draft…"}</p>;
  const evidenceRun = record.validation?.evidence
    ? record.validation
    : record.last_successful_validation;
  const evidence = evidenceRun?.evidence;
  const evidenceCurrent = !dirty && evidenceIsCurrent(record, evidenceRun);
  return (
    <div className="space-y-6">
      <Link className="text-sm text-brand-700" to="/dimensions/drafts">
        ← Dimension drafts
      </Link>
      <DimensionTabs />
      <div className="flex flex-wrap items-start justify-between gap-4">
        <div className="min-w-0">
          <Heading className="break-words">{draft.title}</Heading>
          <p className="mt-2 text-sm text-zinc-500">
            Revision {record.revision} · {record.updated_by} · Drafts are shared
            with your organization.
          </p>
        </div>
        <Badge
          color={
            status === "Ready" || status === "Published"
              ? "teal"
              : status === "Outdated"
                ? "amber"
                : "zinc"
          }
        >
          {status}
        </Badge>
      </div>
      {error ? (
        <p
          role="alert"
          className="rounded-xl bg-red-50 p-4 text-sm text-red-800"
        >
          {error}
        </p>
      ) : null}
      {navigationBlocked ? (
        <div
          role="alert"
          className="rounded-xl bg-amber-50 p-4 space-y-3 text-sm"
        >
          <p>
            Your edits are not saved yet. Wait for saving to finish, correct the
            definition, or retry saving before leaving. You can also discard
            your edits and reload the saved draft.
          </p>
          <Button
            outline
            disabled={!!busy || saving.current}
            onClick={async () => {
              if (busy || saving.current) return;
              setBusy("Reloading saved draft");
              try {
                accept(await proposalApi(`/change-sets/${id}`));
              } catch (e) {
                setError(e.message);
              } finally {
                setBusy("");
              }
            }}
          >
            Discard edits and reload
          </Button>
        </div>
      ) : null}
      {saveFailure && saveFailure.kind !== "conflict" ? (
        <div
          role="alert"
          className="rounded-xl bg-red-50 p-4 space-y-2 text-sm text-red-800"
        >
          <p>Draft not saved. {saveFailure.message}</p>
          <p>
            {saveFailure.kind === "invalid"
              ? "Correct the definition below. Your edits are still here and saving resumes when you change it."
              : "Your edits are still here. Retry when the service is available."}
          </p>
          {saveFailure.kind === "retryable" ? (
            <Button outline onClick={() => setSaveFailure(null)}>
              Retry save
            </Button>
          ) : null}
        </div>
      ) : null}
      {syncError ? (
        <p role="status" className="rounded-xl bg-amber-50 p-3 text-sm">
          Unable to refresh validation status. {syncError} Retrying
          automatically.
        </p>
      ) : null}
      {conflict ? (
        <div role="alert" className="rounded-xl bg-amber-50 p-4 space-y-2">
          <p>
            Someone changed this draft. Your edits are still here. Copy any
            unsaved changes from Advanced definition before reloading and
            merging.
          </p>
          <Button
            outline
            onClick={() =>
              proposalApi(`/change-sets/${id}`)
                .then(accept)
                .catch((e) => setError(e.message))
            }
          >
            Reload current draft
          </Button>
        </div>
      ) : null}
      <div className="flex flex-wrap items-center gap-3 rounded-xl border bg-surface p-4">
        <span role="status" className="mr-auto text-sm text-zinc-500">
          {busy ||
            (saveFailure && saveFailure.kind !== "conflict"
              ? saveFailure.kind === "invalid"
                ? "Definition needs correction"
                : "Draft save paused"
              : advancedDirty
                ? "Use definition to save your JSON edits"
                : dirty
                  ? "Waiting to save…"
                  : status === "Published"
                    ? "Published to your organization"
                    : "Draft saved")}
        </span>
        {editable ? (
          <>
            <label className="text-sm">
              <input
                type="checkbox"
                checked={automatic}
                onChange={(e) => setAutomatic(e.target.checked)}
              />{" "}
              Auto-validate
            </label>
            <Button
              outline
              disabled={dirty || advancedDirty || !!busy || conflict}
              onClick={() =>
                act("Validating", () =>
                  proposalApi(`/change-sets/${id}/validate`, {
                    expected_revision: record.revision,
                  }),
                )
              }
            >
              Validate results
            </Button>
            {record.validation?.status === "running" ? (
              <Button
                outline
                onClick={() =>
                  act("Cancelling", () =>
                    proposalApi(
                      `/validation-runs/${record.validation.id}/cancel`,
                      {},
                    ),
                  )
                }
              >
                Cancel validation
              </Button>
            ) : null}
            <Button
              color="brand"
              disabled={
                !access.can_publish || status !== "Ready" || !!busy || conflict || advancedDirty
              }
              onClick={() =>
                act("Promoting draft", () =>
                  proposalApi(`/change-sets/${id}/commit`, {
                    expected_revision: record.revision,
                    validation_id: record.validation.id,
                    idempotency_key: `proposal-${id}-revision-${record.revision}-validation-${record.validation.id}`,
                  }),
                )
              }
            >
              Promote draft
            </Button>
          </>
        ) : (
          <Button href="/dimensions/history" outline>
            View publication history
          </Button>
        )}
      </div>
      {editable && !access.can_publish ? (
        <p role="note" className="text-sm text-zinc-500">
          Publisher access is required to promote this draft. You can still
          stage changes and validate the results.
        </p>
      ) : null}
      {record.status === "draft" ? <AgentDraftGuide /> : null}
      {record.status === "committed" && draft.charts.length ? (
        <section className="space-y-3 rounded-xl border border-brand-200 bg-brand-50/40 p-4">
          <h2 className="font-semibold">Published charts</h2>
          <div className="flex flex-wrap gap-2">
            {draft.charts.map((chart) => (
              <Button
                key={chart.name}
                outline
                href={`/charts/${encodeURIComponent(chart.name)}`}
              >
                Open {chart.title}
              </Button>
            ))}
          </div>
        </section>
      ) : null}
      <div className="grid items-start gap-6 xl:grid-cols-[minmax(280px,0.85fr)_minmax(0,1.6fr)]">
        <div className="min-w-0 space-y-5">
          {editable ? (
            <details className="rounded-xl border bg-surface p-4">
              <summary className="cursor-pointer text-sm font-medium text-brand-700">
                Use the in-app assistant
              </summary>
              <div className="mt-4">
                <Assistant
                  record={record}
                  disabled={dirty || advancedDirty || !!busy || conflict}
                  onRecord={accept}
                />
              </div>
            </details>
          ) : null}
          <section className="rounded-2xl border bg-surface p-5 space-y-4">
            <h2 className="font-semibold">Definition</h2>
            <label className="block text-sm">
              Draft name
              <Input
                className="mt-1"
                value={draft.title}
                disabled={!editable}
                onChange={(e) =>
                  change((p) => ({ ...p, title: e.target.value }))
                }
              />
            </label>
            {draft.dimensions.map((dim, index) => (
              <div key={dim.name} className="min-w-0 space-y-3 border-t pt-3">
                <h3 className="font-medium break-words">
                  {dim.label || dim.name}
                </h3>
                {dim.type === "custom" ? (
                  <>
                    <p className="text-xs text-zinc-500">
                      Rules run from top to bottom. The first matching rule
                      assigns each cost.
                    </p>
                    {(dim.rules || []).map((rule, at) => (
                      <ProposalRule
                        key={at}
                        rule={rule}
                        index={at}
                        dimension={dim.name}
                        fields={fields}
                        editable={editable}
                        last={at === dim.rules.length - 1}
                        onChange={(next) =>
                          change((p) => {
                            p.dimensions[index].rules[at] = next;
                            return p;
                          })
                        }
                        onRemove={() =>
                          change((p) => {
                            p.dimensions[index].rules.splice(at, 1);
                            return p;
                          })
                        }
                        onMove={(direction) =>
                          change((p) => {
                            const rules = p.dimensions[index].rules;
                            [rules[at], rules[at + direction]] = [
                              rules[at + direction],
                              rules[at],
                            ];
                            return p;
                          })
                        }
                      />
                    ))}
                    {editable ? (
                      <Button
                        outline
                        onClick={() =>
                          change((p) => {
                            p.dimensions[index].rules = [
                              ...(p.dimensions[index].rules || []),
                              {
                                conditions: [
                                  {
                                    column: fields[0] || "provider_name",
                                    op: "eq",
                                    value: "",
                                  },
                                ],
                                value: "New bucket",
                              },
                            ];
                            return p;
                          })
                        }
                      >
                        Add rule
                      </Button>
                    ) : null}
                    <label className="block text-sm">
                      Unmatched costs
                      <Input
                        value={dim.fallback || ""}
                        disabled={!editable}
                        onChange={(e) =>
                          change((p) => {
                            p.dimensions[index].fallback = e.target.value;
                            return p;
                          })
                        }
                      />
                    </label>
                  </>
                ) : (
                  <p className="text-sm text-zinc-500">
                    {dim.type === "tag"
                      ? `Values come from ${dim.name}. Missing tags remain visible as null.`
                      : `Shared costs are allocated using ${dim.allocation?.base_dimension || "the configured base dimension"}. Review allocation settings in Advanced definition.`}
                  </p>
                )}
              </div>
            ))}
            {draft.charts.length ? (
              <h3 className="border-t pt-3 text-sm font-semibold">
                Associated charts
              </h3>
            ) : null}
            {draft.charts.map((chart, index) => (
              <div key={index} className="space-y-3 rounded-xl bg-zinc-50 p-3">
                <label className="block text-sm">
                  Chart title
                  <Input
                    value={chart.title}
                    disabled={!editable}
                    onChange={(e) =>
                      change((p) => {
                        p.charts[index].title = e.target.value;
                        return p;
                      })
                    }
                  />
                </label>
                <div className="grid grid-cols-2 gap-2">
                  <label className="text-sm">
                    From
                    <Input
                      type="date"
                      value={chart.spec.time_range.start.slice(0, 10)}
                      disabled={!editable}
                      onChange={(e) =>
                        change((p) => {
                          p.charts[index].spec.time_range.start =
                            e.target.value;
                          return p;
                        })
                      }
                    />
                  </label>
                  <label className="text-sm">
                    To
                    <Input
                      type="date"
                      value={chart.spec.time_range.end.slice(0, 10)}
                      disabled={!editable}
                      onChange={(e) =>
                        change((p) => {
                          p.charts[index].spec.time_range.end = e.target.value;
                          return p;
                        })
                      }
                    />
                  </label>
                </div>
                <label className="block text-sm">
                  Presentation
                  <Select
                    value={chart.kind}
                    disabled={!editable}
                    onChange={(e) =>
                      change((p) => {
                        p.charts[index].kind = e.target.value;
                        p.charts[index].spec.include_time_series =
                          e.target.value === "time_series";
                        return p;
                      })
                    }
                  >
                    <option value="bar">Ranked bars</option>
                    <option value="time_series">Time series</option>
                    <option value="table">Table</option>
                  </Select>
                </label>
              </div>
            ))}
            <details>
              <summary className="cursor-pointer text-sm text-brand-700">
                Advanced definition
              </summary>
              <p className="my-2 text-xs text-zinc-500">
                Edit the full structured draft, including conditions,
                dependencies, and assertions. Changes here are staged only when
                you select Use definition.
              </p>
              <Textarea
                aria-label="Draft JSON"
                className="mt-2 font-mono text-xs"
                rows={16}
                value={advanced}
                disabled={!editable}
                onChange={(e) => setAdvanced(e.target.value)}
              />
              {editable ? (
                <Button
                  className="mt-2"
                  outline
                  onClick={() => {
                    try {
                      const parsed = JSON.parse(advanced);
                      if (
                        !parsed.title ||
                        !Array.isArray(parsed.charts) ||
                        !Array.isArray(parsed.dimensions) ||
                        parsed.charts.some(
                          (c) =>
                            !c.name ||
                            !c.title ||
                            !c.spec?.time_range?.start ||
                            !c.spec?.time_range?.end,
                        ) ||
                        parsed.dimensions.some(
                          (d) =>
                            !d.name ||
                            (d.rules &&
                              (!Array.isArray(d.rules) ||
                                d.rules.some(
                                  (r) => !Array.isArray(r.conditions),
                                ))),
                        )
                      )
                        throw new Error(
                          "Provide title, charts, and dimensions",
                        );
                      setDraft(parsed);
                      setAdvanced(JSON.stringify(parsed, null, 2));
                      setSaveFailure(null);
                      setError("");
                    } catch (e) {
                      setError(e.message);
                    }
                  }}
                >
                  Use definition
                </Button>
              ) : null}
            </details>
          </section>
        </div>
        <section className="min-w-0 rounded-2xl border bg-surface p-5 space-y-5">
          <div className="flex flex-wrap gap-2" aria-label="Review sections">
            {[
              ["results", "Results"],
              ["impact", "Impact"],
              ["changes", "Changes"],
              ["history", "History"],
            ].map(([key, label]) => (
              <Button
                key={key}
                outline={tab !== key}
                color={tab === key ? "teal" : undefined}
                onClick={() => setTab(key)}
              >
                {label}
              </Button>
            ))}
          </div>
          {!evidenceCurrent && evidence ? (
            <p className="rounded-lg bg-amber-50 p-3 text-sm">
              These results belong to revision {evidenceRun.revision} and data
              revision {evidenceRun.data_revision}. Validate your current draft
              to refresh them.
            </p>
          ) : null}
          {record.validation?.error ? (
            <div className="space-y-3">
              <p role="alert" className="text-sm text-red-800">
                {record.validation.error}
              </p>
              {record.validation.error.includes("rebase") ? (
                <Button
                  outline
                  disabled={dirty || !!busy || conflict}
                  onClick={async () => {
                    const r = await act("Rebasing", () =>
                      proposalApi(`/change-sets/${id}/rebase`, {
                        expected_revision: record.revision,
                      }),
                    );
                    if (r) accept(r);
                  }}
                >
                  Adopt current published baseline
                </Button>
              ) : null}
            </div>
          ) : null}
          {tab === "results"
            ? evidence?.charts?.map((c) => (
                <SavedChartResult
                  key={c.chart}
                  chart={{
                    name: c.chart,
                    title: c.title,
                    kind:
                      evidenceRun.revision === record.revision
                        ? record.proposal.charts.find((v) => v.name === c.chart)
                            ?.kind || "table"
                        : "table",
                    spec: c.after.query,
                  }}
                  result={c.after}
                />
              )) || (
                <p className="py-12 text-center text-sm text-zinc-500">
                  Validate the draft to see exact results and metric coverage.
                </p>
              )
            : null}
          {tab === "impact" ? (
            <div className="space-y-6">
              {evidence?.impact?.map((i) => (
                <div key={i.dimension} className="space-y-3">
                  <h3 className="font-semibold">{i.dimension}</h3>
                  <p className="text-xs text-zinc-500">
                    {i.metric || "effective_cost"} by bucket. New dimensions are
                    compared with no prior assignments.
                  </p>
                  {i.coverage ? (
                    <div className="space-y-2 rounded-xl bg-zinc-50 p-3">
                      <p className="text-sm font-medium">
                        {unassignedPercentage(i.coverage)
                          ? `${unassignedPercentage(i.coverage)} of records unassigned`
                          : "No records in this scope"}
                      </p>
                      <p className="text-xs text-zinc-500">
                        Actual fallback assignments and missing output values
                        count as unassigned. Positive amounts and credits are
                        reported separately.
                      </p>
                      <ResultTable
                        rows={[
                          {
                            assignment: "All records",
                            records: i.coverage.records,
                            positive_amount: i.coverage.positive_amount,
                            credit_amount: i.coverage.credit_amount,
                            net_amount: i.coverage.net_amount,
                          },
                          {
                            assignment: "Unassigned",
                            records: i.coverage.unassigned_records,
                            positive_amount:
                              i.coverage.unassigned_positive_amount,
                            credit_amount: i.coverage.unassigned_credit_amount,
                            net_amount: i.coverage.unassigned_net_amount,
                          },
                        ]}
                      />
                    </div>
                  ) : null}
                  <ResultTable
                    rows={bucketChanges(
                      i.before?.rows,
                      i.after.rows,
                      i.dimension,
                      i.metric,
                    )}
                  />
                  {i.rule_matches ? (
                    <>
                      <h4 className="text-sm font-medium">
                        Which rule assigned the costs?
                      </h4>
                      <ResultTable rows={i.rule_matches.rows} />
                      {i.warnings?.map((w) => (
                        <p key={w} className="text-sm text-amber-800">
                          {w}
                        </p>
                      ))}
                      {i.examples ? (
                        <details>
                          <summary className="cursor-pointer text-sm text-brand-700">
                            Representative resource groups (up to 20)
                          </summary>
                          <ResultTable rows={i.examples.rows} />
                        </details>
                      ) : null}
                    </>
                  ) : null}
                </div>
              ))}
              <p className="text-sm text-zinc-500">
                {evidence?.qualification ||
                  "Validation will show assignment changes, rule matches and exact cost conservation."}
              </p>
            </div>
          ) : null}
          {tab === "changes" ? (
            <div className="space-y-4">
              <p className="text-sm">
                {draft.dimensions.length} dimension changes ·{" "}
                {draft.charts.length} chart changes ·{" "}
                {(draft.delete_dimensions?.length || 0) +
                  (draft.delete_charts?.length || 0)}{" "}
                deletions
              </p>
              {proposalChanges(record.base_model, draft).map((change) => (
                <section
                  key={`${change.kind}-${change.name}`}
                  className="min-w-0 space-y-3 rounded-xl border p-4"
                >
                  <div className="flex flex-wrap items-center gap-2">
                    <Badge
                      color={
                        change.action === "Deleted"
                          ? "red"
                          : change.action === "Unchanged"
                            ? "zinc"
                            : "teal"
                      }
                    >
                      {change.action}
                    </Badge>
                    <h3 className="break-words font-medium">{change.name}</h3>
                    <span className="text-xs text-zinc-500">{change.kind}</span>
                  </div>
                  {change.fields.map((field) => (
                    <div
                      className="space-y-1 border-t pt-2 text-sm"
                      key={field.label}
                    >
                      <h4 className="font-medium">{field.label}</h4>
                      <p className="break-words text-zinc-500">
                        <span className="font-medium">Before: </span>
                        {field.before}
                      </p>
                      <p className="break-words text-brand-800">
                        <span className="font-medium">After: </span>
                        {field.after}
                      </p>
                    </div>
                  ))}
                  {!change.fields.length ? (
                    <p className="text-sm text-zinc-500">
                      This definition matches the published version.
                    </p>
                  ) : null}
                </section>
              ))}
              <details>
                <summary className="cursor-pointer text-sm text-brand-700">
                  Full structured changes
                </summary>
                <pre className="mt-2 max-h-96 overflow-auto rounded-lg bg-zinc-50 p-3 text-xs">
                  {JSON.stringify(draft, null, 2)}
                </pre>
              </details>
            </div>
          ) : null}
          {tab === "history" ? (
            <ol className="space-y-4">
              {record.events?.map((event) => (
                <li
                  className="border-l-2 border-brand-200 pl-3 text-sm"
                  key={event.id}
                >
                  <p className="font-medium">
                    {event.event === "committed" ? "Published" : event.event} ·{" "}
                    {event.actor}
                  </p>
                  <time className="text-xs text-zinc-500">
                    {event.created_at}
                  </time>
                  {event.detail?.request ? (
                    <p className="mt-1">{event.detail.request}</p>
                  ) : null}
                  {event.detail?.explanation ? (
                    <p className="mt-1 text-zinc-600">
                      {event.detail.explanation}
                    </p>
                  ) : null}
                </li>
              ))}
            </ol>
          ) : null}
        </section>
      </div>
    </div>
  );
}
