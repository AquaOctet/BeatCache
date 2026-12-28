// Analysis progress (R22, F1): per-root waiting / done / failed counts fed by
// the progress channel, plus an expandable list of failed samples with their
// reasons so failures are never silent.

import { useEffect, useState } from "react";
import { api, type FailedSample, type Root, type RootProgress } from "../lib/api";

export interface ProgressBarProps {
  progress: RootProgress[];
  roots: Map<number, Root>;
  /** Errors and notices from anywhere in the app; the last one is shown. */
  messages: string[];
  /** Drops the shown message, which reveals the one before it. */
  onNextMessage: () => void;
  onDismissMessages: () => void;
}

const samples = (n: number) => `${n.toLocaleString("en-US")} ${n === 1 ? "sample" : "samples"}`;

/** What the analysis is doing, and what it cannot do while folders are offline. */
function summaryText(progress: RootProgress[], totals: Omit<RootProgress, "root">): string {
  const n = (count: number) => count.toLocaleString("en-US");
  const { waiting, done, failed, offlineWaiting, offlineTotal } = totals;
  const folders = (holds: (r: RootProgress) => number) =>
    progress.filter((r) => holds(r) > 0).length === 1 ? "an offline folder" : "offline folders";
  const parts: string[] = [];
  if (waiting > 0) parts.push(`Analyzing: ${n(waiting)} waiting, ${n(done)} done`);
  else if (done + failed > 0) parts.push(offlineWaiting > 0 ? `${n(done)} done` : `Analysis complete: ${n(done)} done`);
  if (offlineWaiting > 0) parts.push(`${samples(offlineWaiting)} waiting for ${folders((r) => r.offlineWaiting)}`);
  else if (parts.length === 0 && offlineTotal > 0) parts.push(`${samples(offlineTotal)} in ${folders((r) => r.offlineTotal)}`);
  return parts.join(" · ") || "Nothing indexed yet";
}

export default function ProgressBar({ progress, roots, messages, onNextMessage, onDismissMessages }: ProgressBarProps) {
  const [showFailed, setShowFailed] = useState(false);
  const [failed, setFailed] = useState<FailedSample[]>([]);

  const totals = progress.reduce(
    (t, r) => ({
      waiting: t.waiting + r.waiting,
      done: t.done + r.done,
      failed: t.failed + r.failed,
      offlineWaiting: t.offlineWaiting + r.offlineWaiting,
      offlineTotal: t.offlineTotal + r.offlineTotal,
    }),
    { waiting: 0, done: 0, failed: 0, offlineWaiting: 0, offlineTotal: 0 },
  );
  const all = totals.waiting + totals.done + totals.failed + totals.offlineWaiting;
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
        {totals.waiting > 0 && (
          <div className="meter" aria-label="Analysis progress">
            <div className="meter-fill" style={{ width: `${pct}%` }} />
          </div>
        )}
        <span>{summaryText(progress, totals)}</span>
        {totals.failed > 0 && (
          <button type="button" className="mini danger" onClick={() => setShowFailed((s) => !s)} aria-expanded={showFailed}>
            {totals.failed.toLocaleString("en-US")} failed {showFailed ? "▾" : "▸"}
          </button>
        )}
        {progress.length > 1 && (
          <span className="per-root">
            {progress.map((r) => (
              <span key={r.root} className="root-progress" title={roots.get(r.root)?.path ?? ""}>
                {rootName(r.root)}: {r.offlineTotal > 0 ? "offline" : `${r.done}/${r.waiting + r.done + r.failed}`}
                {r.failed > 0 ? ` (${r.failed} failed)` : ""}
              </span>
            ))}
          </span>
        )}
        {messages.length > 0 && (
          <span className="error-text">
            {messages[messages.length - 1]}{" "}
            {messages.length > 1 && (
              <button type="button" className="mini" onClick={onNextMessage}>
                {messages.length - 1} more
              </button>
            )}{" "}
            <button type="button" className="mini" onClick={onDismissMessages} aria-label="Dismiss message">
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
