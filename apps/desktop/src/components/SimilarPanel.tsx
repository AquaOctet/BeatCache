// Similar sounds (R14, AE10): ranked neighbors of the reference within the
// current folder scope or the whole library. Previewing a neighbor keeps the
// reference and its ranking (F3). Sounds that are not close are left out. When
// the reference has no vector yet the query is unavailable and "analyze now"
// moves it to the front of the queue.

import { useEffect, useState } from "react";
import { api, type Root, type SampleDetail, type SampleRow, type Scope, type SimilarResult } from "../lib/api";
import { absolutePath } from "../lib/api";
import { bpmText } from "../lib/grid";
import { useStored } from "../lib/useStored";
import { useFileDrag, type OnDrag } from "../lib/useFileDrag";
import { formatDuration } from "./SampleList";

export interface SimilarPanelProps {
  reference: SampleRow | null;
  /** The sample shown in the waveform; highlighted if it is a neighbor. */
  currentId: number | null;
  scope: Scope;
  roots: Map<number, Root>;
  /** The row with the tempo chosen for it. */
  withChoice?: (row: SampleRow) => SampleRow;
  /** Bumped when analysis progress arrives so a pending reference refreshes. */
  refreshTick: number;
  onPreview: (row: SampleRow) => void;
  /** Ranks against this neighbor from now on. */
  onUseAsReference: (row: SampleRow) => void;
  onDrag: OnDrag;
  onAnalyzeNow: (sampleId: number) => void;
}

const K = 50;
/** Quiet time before ranking, so stepping through a list with the arrow
 * keys does not run a library-wide search for every sample passed. */
const SETTLE_MS = 200;

const folderOf = (row: SampleRow) => row.relPath.split("/").slice(0, -1).join("/");

export default function SimilarPanel({
  reference,
  currentId,
  scope,
  roots,
  withChoice = (row) => row,
  refreshTick,
  onPreview,
  onUseAsReference,
  onDrag,
  onAnalyzeNow,
}: SimilarPanelProps) {
  const { arm: armDrag } = useFileDrag(onDrag);
  const [wholeLibrary, setWholeLibrary] = useStored("similar.library", (stored) => stored !== "false");
  const [detail, setDetail] = useState<SampleDetail | null>(null);
  const [result, setResult] = useState<SimilarResult | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [queued, setQueued] = useState(false);

  const referenceId = reference?.sampleId ?? null;
  // Progress ticks only matter while the reference is still waiting for its
  // vector; a ranked list is not re-queried (and does not flicker) on them.
  const pendingTick = detail?.hasVector ? 0 : refreshTick;
  // A folder that went offline, returned, or was removed changes who can be a
  // neighbor.
  const reachable = [...roots.values()].filter((r) => r.state !== "offline").map((r) => r.id).join();
  // Without a folder picked in the tree, "This folder" is the one the
  // reference is in; everything would be the same as "Whole library".
  const folder: Scope =
    scope.folder === null && reference ? { root: reference.rootId, folder: folderOf(reference) || null } : scope;
  const effectiveScope: Scope = wholeLibrary ? { root: null, folder: null } : folder;

  useEffect(() => {
    setQueued(false);
  }, [referenceId]);

  useEffect(() => {
    if (referenceId === null) {
      setDetail(null);
      setResult(null);
      return;
    }
    let live = true;
    setLoading(true);
    setError(null);
    const timer = setTimeout(async () => {
      try {
        const d = await api.sampleDetail(referenceId);
        if (!live) return;
        setDetail(d);
        if (d?.hasVector) {
          const r = await api.similar(referenceId, effectiveScope, K);
          if (live) setResult(r);
        } else {
          setResult(null);
        }
      } catch (e) {
        if (live) setError(String(e));
      } finally {
        if (live) setLoading(false);
      }
    }, SETTLE_MS);
    return () => {
      live = false;
      clearTimeout(timer);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [referenceId, effectiveScope.root, effectiveScope.folder, pendingTick, reachable]);

  const analyzeNow = () => {
    if (referenceId === null) return;
    onAnalyzeNow(referenceId);
    setQueued(true);
  };

  return (
    <aside className="similar-panel" aria-label="Similar sounds">
      <div className="panel-header">
        <h2>Similar sounds</h2>
        <div className="segments" role="group" aria-label="Similarity scope">
          <button
            type="button"
            className={!wholeLibrary ? "active" : undefined}
            aria-pressed={!wholeLibrary}
            title={folder.folder ?? undefined}
            onClick={() => setWholeLibrary(false)}
          >
            This folder
          </button>
          <button
            type="button"
            className={wholeLibrary ? "active" : undefined}
            aria-pressed={wholeLibrary}
            onClick={() => setWholeLibrary(true)}
          >
            Whole library
          </button>
        </div>
      </div>
      {reference === null && <div className="empty">Select a sample to find similar sounds.</div>}
      {reference !== null && (
        <div className="reference" title={reference.relPath}>
          Reference: <strong>{reference.name}</strong>
        </div>
      )}
      {error && <div className="banner error">{error}</div>}
      {reference !== null && detail !== null && !detail.hasVector && (
        <div className="banner">
          {detail.state === "failed"
            ? `Analysis failed${detail.failureReason ? `: ${detail.failureReason}` : ""}.`
            : detail.state === "missing"
              ? "This sample is missing on disk."
              : "This sample has not been analyzed yet, so similar sounds are unavailable."}
          {detail.state !== "missing" && (
            <div>
              <button type="button" className="mini" onClick={analyzeNow} disabled={queued}>
                {queued ? "queued at the front" : "analyze now"}
              </button>
            </div>
          )}
        </div>
      )}
      {loading && <div className="muted">Searching…</div>}
      {result && (
        <>
          {result.excludedWithoutVector > 0 && (
            <div className="muted note">
              {result.excludedWithoutVector.toLocaleString("en-US")} in scope not yet analyzed and excluded.
            </div>
          )}
          {result.neighbors.length === 0 ? (
            <div className="empty">Nothing here sounds close to it.</div>
          ) : (
            <ul className="similar-list">
              {result.neighbors.map(({ row }) => {
                const { tempo } = withChoice(row);
                return (
                  <li
                    key={row.sampleId}
                    className={`similar-row${row.sampleId === currentId ? " current" : ""}`}
                    aria-current={row.sampleId === currentId}
                    onPointerDown={(e) => {
                      if (e.button !== 0 || (e.target as HTMLElement).closest("button")) return;
                      onPreview(row);
                      const p = absolutePath(roots, row);
                      if (p) armDrag(e, () => [p]);
                    }}
                    title={row.relPath}
                  >
                    <span className="similar-name">
                      {row.name}
                      <span className="similar-folder">{folderOf(row).split("/").slice(-2).join(" / ")}</span>
                    </span>
                    <span className="similar-facts">
                      {tempo && <span>{bpmText(tempo.bpm)} BPM</span>}
                      <span className="muted">{formatDuration(row.duration)}</span>
                    </span>
                    <button
                      type="button"
                      className="mini"
                      title="Find sounds similar to this one"
                      aria-label={`Use ${row.name} as the reference`}
                      onClick={() => onUseAsReference(row)}
                    >
                      ≈
                    </button>
                  </li>
                );
              })}
            </ul>
          )}
        </>
      )}
    </aside>
  );
}
