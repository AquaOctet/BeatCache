// Virtualized sample list (R20, KTD2): name, category (with corrections and
// an "uncertain" badge), BPM, key, duration, loudness, brightness, and the
// analysis state badge (R22). Multi-select, keyboard preview, and native
// drag-out once the pointer moves with the button held (KTD8).

import { useCallback, useEffect, useMemo, useRef, type KeyboardEvent, type PointerEvent } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { absolutePath, api, type Category, type Root, type SampleRow, type Sort, type SortKey } from "../lib/api";

export interface SampleListProps {
  /**
   * One slot per match. The app fills it page by page, so a slot can be
   * empty (`undefined`) until the list scrolls near it.
   */
  rows: (SampleRow | undefined)[];
  total: number;
  categories: Category[];
  roots: Map<number, Root>;
  selected: Set<number>;
  focusedId: number | null;
  sort: Sort;
  loading?: boolean;
  onSortChange: (sort: Sort) => void;
  /** New selection; `autoPlay` asks the app to preview the focused sample. */
  onSelect: (selected: Set<number>, focusedId: number | null, autoPlay: boolean) => void;
  /** First and last row index currently rendered; the app loads those rows. */
  onVisibleRange?: (start: number, end: number) => void;
  onCorrect: (sampleId: number, category: string | null) => void;
  onAnalyzeNow: (sampleId: number) => void;
  onRetrain: () => void;
  /** A retrain is running (it takes seconds on a large library). */
  retraining?: boolean;
  onStop: () => void;
  /** Overrides the native drag for tests. */
  onDrag?: (paths: string[]) => void;
  /** Scroll viewport size before layout; used by tests under jsdom. */
  initialRect?: { width: number; height: number };
}

const ROW_HEIGHT = 28;
/** Pointer travel, in pixels, before a press on a row becomes a drag. A
 * plain click must not open a native drag session. */
const DRAG_THRESHOLD = 5;

export function formatDuration(s: number | null): string {
  if (s === null) return "";
  if (s < 10) return `${s.toFixed(2)}s`;
  if (s < 60) return `${s.toFixed(1)}s`;
  const m = Math.floor(s / 60);
  return `${m}:${Math.floor(s % 60)
    .toString()
    .padStart(2, "0")}`;
}

export function formatNumber(n: number | null, digits = 0): string {
  return n === null ? "" : n.toFixed(digits);
}

function categoryName(categories: Category[], id: string | null): string {
  if (id === null) return "";
  return categories.find((c) => c.id === id)?.name ?? id;
}

export default function SampleList(props: SampleListProps) {
  const {
    rows,
    total,
    categories,
    roots,
    selected,
    focusedId,
    sort,
    loading,
    onSortChange,
    onSelect,
    onVisibleRange,
    onCorrect,
    onAnalyzeNow,
    onRetrain,
    retraining,
    onStop,
    onDrag,
    initialRect,
  } = props;
  const parentRef = useRef<HTMLDivElement>(null);
  const anchorRef = useRef<number | null>(null);
  /** A press that becomes a drag if the pointer travels far enough. */
  const pendingDrag = useRef<{ x: number; y: number; paths: string[] } | null>(null);

  useEffect(() => {
    const onMove = (e: globalThis.PointerEvent) => {
      const p = pendingDrag.current;
      if (!p) return;
      if ((e.buttons & 1) === 0) {
        pendingDrag.current = null;
        return;
      }
      if (Math.hypot(e.clientX - p.x, e.clientY - p.y) < DRAG_THRESHOLD) return;
      pendingDrag.current = null;
      // The button is still down, so the native drag session can attach.
      if (onDrag) onDrag(p.paths);
      else api.startDrag(p.paths).catch((err) => console.warn("drag failed", err));
    };
    const cancel = () => {
      pendingDrag.current = null;
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", cancel);
    window.addEventListener("pointercancel", cancel);
    return () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", cancel);
      window.removeEventListener("pointercancel", cancel);
    };
  }, [onDrag]);

  const virtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => parentRef.current,
    estimateSize: () => ROW_HEIGHT,
    overscan: 10,
    ...(initialRect
      ? {
          initialRect,
          // jsdom reports a 0x0 rect; keep the given size for tests.
          observeElementRect: (_: unknown, cb: (rect: { width: number; height: number }) => void) => {
            cb(initialRect);
            return () => {};
          },
        }
      : {}),
  });

  const focusedIndex = useMemo(
    () => (focusedId === null ? -1 : rows.findIndex((r) => r?.sampleId === focusedId)),
    [rows, focusedId],
  );
  const byId = useMemo(() => {
    const map = new Map<number, SampleRow>();
    // `forEach` skips the unloaded slots of a sparse list.
    rows.forEach((r) => r && map.set(r.sampleId, r));
    return map;
  }, [rows]);

  const virtualItems = virtualizer.getVirtualItems();
  const firstVisible = virtualItems.length > 0 ? virtualItems[0].index : 0;
  const lastVisible = virtualItems.length > 0 ? virtualItems[virtualItems.length - 1].index : 0;
  useEffect(() => {
    onVisibleRange?.(firstVisible, lastVisible);
  }, [firstVisible, lastVisible, rows.length, onVisibleRange]);

  // A new listing (scope, filter, or sort changed) starts from the top.
  const hadRows = useRef(false);
  useEffect(() => {
    if (rows.length > 0 && !hadRows.current && parentRef.current) parentRef.current.scrollTop = 0;
    hadRows.current = rows.length > 0;
  }, [rows.length]);

  useEffect(() => {
    if (focusedIndex >= 0) virtualizer.scrollToIndex(focusedIndex, { align: "auto" });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [focusedIndex]);

  const selectIndex = useCallback(
    (index: number, mode: "single" | "toggle" | "range", autoPlay: boolean) => {
      const row = rows[index];
      if (!row) {
        // Not loaded yet: bring it into view so the app fetches it.
        if (index >= 0 && index < rows.length) virtualizer.scrollToIndex(index, { align: "auto" });
        return;
      }
      let next: Set<number>;
      if (mode === "toggle") {
        next = new Set(selected);
        if (next.has(row.sampleId)) next.delete(row.sampleId);
        else next.add(row.sampleId);
        anchorRef.current = index;
      } else if (mode === "range" && anchorRef.current !== null) {
        const [a, b] = [anchorRef.current, index].sort((x, y) => x - y);
        next = new Set(selected);
        for (let i = a; i <= b; i++) {
          const r = rows[i];
          if (r) next.add(r.sampleId);
        }
      } else {
        next = new Set([row.sampleId]);
        anchorRef.current = index;
      }
      onSelect(next, row.sampleId, autoPlay);
    },
    [rows, selected, onSelect, virtualizer],
  );

  const handlePointerDown = (index: number) => (e: PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    const target = e.target as HTMLElement;
    if (target.closest("select, button")) return;
    const row = rows[index];
    if (!row) return;
    const toggle = e.metaKey || e.ctrlKey;
    const range = e.shiftKey;
    const alreadySelected = selected.has(row.sampleId);
    // Selection first so a drag that swallows the click still leaves the
    // row selected and previewed.
    if (toggle) selectIndex(index, "toggle", false);
    else if (range) selectIndex(index, "range", false);
    else if (!alreadySelected || selected.size <= 1) selectIndex(index, "single", true);
    else onSelect(selected, row.sampleId, true);

    // KTD8: the native drag needs the button held, so it is armed here and
    // started from the first pointer move past the threshold.
    const dragIds = alreadySelected && !toggle ? [...selected] : [row.sampleId];
    const paths = dragIds
      .map((id) => byId.get(id))
      .filter((r): r is SampleRow => r !== undefined && r.state !== "missing")
      .map((r) => absolutePath(roots, r))
      .filter((p): p is string => p !== null);
    if (paths.length === 0) return;
    pendingDrag.current = { x: e.clientX, y: e.clientY, paths };
  };

  const handleKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (rows.length === 0) return;
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      const delta = e.key === "ArrowDown" ? 1 : -1;
      const base = focusedIndex < 0 ? (delta > 0 ? -1 : rows.length) : focusedIndex;
      const next = Math.min(rows.length - 1, Math.max(0, base + delta));
      selectIndex(next, e.shiftKey ? "range" : "single", true);
    } else if (e.key === " ") {
      e.preventDefault();
      onStop();
    } else if (e.key === "Home") {
      e.preventDefault();
      selectIndex(0, "single", true);
    } else if (e.key === "End") {
      e.preventDefault();
      selectIndex(rows.length - 1, "single", true);
    } else if (e.key === "a" && (e.metaKey || e.ctrlKey)) {
      e.preventDefault();
      // Selects what is loaded; rows never scrolled to are not in memory.
      onSelect(new Set(byId.keys()), focusedId, false);
    }
  };

  const header = (key: SortKey, label: string) => {
    const active = sort.key === key;
    return (
      <button
        type="button"
        className={`col-head${active ? " active" : ""}`}
        onClick={() => onSortChange({ key, descending: active ? !sort.descending : false })}
        aria-sort={active ? (sort.descending ? "descending" : "ascending") : "none"}
      >
        {label}
        {active ? (sort.descending ? " ▼" : " ▲") : ""}
      </button>
    );
  };

  return (
    <div className="sample-list" role="table" aria-rowcount={rows.length}>
      <div className="sample-list-head" role="row">
        <div className="col col-name">{header("name", "Name")}</div>
        <div className="col col-category">
          {header("category", "Category")}
          <button type="button" className="mini" onClick={onRetrain} disabled={retraining} title="Retrain the category head from your corrections now">
            {retraining ? "Retraining…" : "Retrain now"}
          </button>
        </div>
        <div className="col col-num">{header("bpm", "BPM")}</div>
        <div className="col col-key">Key</div>
        <div className="col col-num">{header("duration", "Dur")}</div>
        <div className="col col-num">{header("loudness", "LUFS")}</div>
        <div className="col col-num">Bright</div>
        <div className="col col-state">{header("state", "State")}</div>
      </div>
      <div
        ref={parentRef}
        className="sample-list-body"
        tabIndex={0}
        onKeyDown={handleKeyDown}
        aria-label="Samples"
        data-testid="sample-list-body"
      >
        {rows.length === 0 ? (
          <div className="empty">{loading ? "Loading…" : "No samples match this scope and filter."}</div>
        ) : (
          <div style={{ height: virtualizer.getTotalSize(), position: "relative", width: "100%" }}>
            {virtualItems.map((item) => {
              const row = rows[item.index];
              if (!row) {
                return (
                  <div
                    key={`pending-${item.index}`}
                    role="row"
                    data-index={item.index}
                    className="sample-row pending"
                    style={{
                      position: "absolute",
                      top: 0,
                      left: 0,
                      width: "100%",
                      height: item.size,
                      transform: `translateY(${item.start}px)`,
                    }}
                  >
                    <div className="col col-name muted">…</div>
                  </div>
                );
              }
              const isSelected = selected.has(row.sampleId);
              const uncertain = row.state === "analyzed" && row.category === null;
              return (
                <div
                  key={row.sampleId}
                  role="row"
                  data-index={item.index}
                  aria-selected={isSelected}
                  className={`sample-row state-${row.state}${isSelected ? " selected" : ""}${
                    row.sampleId === focusedId ? " focused" : ""
                  }`}
                  style={{
                    position: "absolute",
                    top: 0,
                    left: 0,
                    width: "100%",
                    height: item.size,
                    transform: `translateY(${item.start}px)`,
                  }}
                  onPointerDown={handlePointerDown(item.index)}
                >
                  <div className="col col-name" title={row.relPath}>
                    {row.name}
                  </div>
                  <div className="col col-category">
                    {uncertain && <span className="badge badge-uncertain">uncertain</span>}
                    {row.state === "analyzed" || uncertain ? (
                      <select
                        aria-label={`Category for ${row.name}`}
                        value={row.category ?? ""}
                        onChange={(e) => onCorrect(row.sampleId, e.target.value === "" ? null : e.target.value)}
                        onPointerDown={(e) => e.stopPropagation()}
                      >
                        <option value="">{uncertain ? "—" : categoryName(categories, row.category)}</option>
                        {categories.map((c) => (
                          <option key={c.id} value={c.id}>
                            {c.name}
                          </option>
                        ))}
                      </select>
                    ) : (
                      <span className="muted">{categoryName(categories, row.category)}</span>
                    )}
                    {row.isLoop ? <span className="badge badge-loop">loop</span> : null}
                  </div>
                  <div className="col col-num">{formatNumber(row.bpm)}</div>
                  <div className="col col-key">{row.key ?? ""}</div>
                  <div className="col col-num">{formatDuration(row.duration)}</div>
                  <div className="col col-num">{formatNumber(row.loudnessLufs, 1)}</div>
                  <div className="col col-num">{formatNumber(row.brightness)}</div>
                  <div className="col col-state">
                    {row.state !== "analyzed" && <span className={`badge badge-${row.state}`}>{row.state}</span>}
                    {(row.state === "waiting" || row.state === "failed") && (
                      <button
                        type="button"
                        className="mini"
                        onClick={() => onAnalyzeNow(row.sampleId)}
                        onPointerDown={(e) => e.stopPropagation()}
                      >
                        analyze now
                      </button>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </div>
      <div className="sample-list-foot">
        {total.toLocaleString("en-US")} samples
        {selected.size > 1 ? ` · ${selected.size} selected` : ""}
      </div>
    </div>
  );
}
