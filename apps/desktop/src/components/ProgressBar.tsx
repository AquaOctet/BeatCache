// Analysis progress (R22, F1): per-root waiting / done / failed counts fed by
// the progress channel, plus an expandable list of failed samples with their
// reasons so failures are never silent.

import { useEffect, useState } from "react";
import { api, type FailedSample, type Root, type RootProgress } from "../lib/api";

export interface ProgressBarProps {
  progress: RootProgress[];
  roots: Map<number, Root>;
  /** Last error or notice from anywhere in the app, if any. */
  lastError: string | null;
  onDismissError: () => void;
}

export default function ProgressBar({ progress, roots, lastError, onDismissError }: ProgressBarProps) {
  const [showFailed, setShowFailed] = useState(false);
  const [failed, setFailed] = useState<FailedSample[]>([]);

  const totals = progress.reduce(
    (t, r) => ({ waiting: t.waiting + r.waiting, done: t.done + r.done, failed: t.failed + r.failed }),
    { waiting: 0, done: 0, failed: 0 },
  );
  const all = totals.waiting + totals.done + totals.failed;
  const pct = all === 0 ? 100 : Math.round(((totals.done + totals.failed) / all) * 100);

  useEffect(() => {
    if (!showFailed) return;
    let live = true;
    api
      .failedSamples(200)
      .then((f) => live && setFailed(f))
      .catch(() => live && setFailed([]));
    return () => {
      live = false;
    };
  }, [showFailed, totals.failed]);

  const rootName = (id: number) => {
    const r = roots.get(id);
    if (!r) return `root ${id}`;
    return r.path.replace(/\/+$/, "").split("/").pop() || r.path;
  };

  return (
    <footer className="progress-bar" role="status" aria-live="polite">
      <div className="progress-summary">
        <div className="meter" aria-label="Analysis progress">
          <div className="meter-fill" style={{ width: `${pct}%` }} />
        </div>
        <span>
          {totals.waiting > 0
            ? `Analyzing: ${totals.waiting.toLocaleString("en-US")} waiting, ${totals.done.toLocaleString("en-US")} done`
            : all === 0
              ? "Nothing indexed yet"
              : `Analysis complete: ${totals.done.toLocaleString("en-US")} done`}
        </span>
        {totals.failed > 0 && (
          <button type="button" className="mini danger" onClick={() => setShowFailed((s) => !s)} aria-expanded={showFailed}>
            {totals.failed.toLocaleString("en-US")} failed {showFailed ? "▾" : "▸"}
          </button>
        )}
        {progress.length > 1 && (
          <span className="per-root">
            {progress.map((r) => (
              <span key={r.root} className="root-progress" title={roots.get(r.root)?.path ?? ""}>
                {rootName(r.root)}: {r.done}/{r.waiting + r.done + r.failed}
                {r.failed > 0 ? ` (${r.failed} failed)` : ""}
              </span>
            ))}
          </span>
        )}
        {lastError && (
          <span className="error-text">
            {lastError}{" "}
            <button type="button" className="mini" onClick={onDismissError} aria-label="Dismiss message">
              ✕
            </button>
          </span>
        )}
      </div>
      {showFailed && (
        <ul className="failed-list">
          {failed.length === 0 && <li className="muted">Loading…</li>}
          {failed.map((f) => (
            <li key={f.sampleId}>
              <span className="failed-path" title={f.relPath ?? ""}>
                {f.rootId !== null ? `${rootName(f.rootId)}/` : ""}
                {f.relPath ?? `sample ${f.sampleId}`}
              </span>
              <span className="muted"> — {f.reason}</span>
            </li>
          ))}
        </ul>
      )}
    </footer>
  );
}
