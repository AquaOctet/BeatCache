// Virtualized sample list (R20, KTD2): name, category (with corrections and
// an "uncertain" badge), BPM, key, duration, loudness, brightness, and the
// analysis state badge (R22). Multi-select, keyboard preview, and native
// drag-out once the pointer moves with the button held (KTD8).

import { useCallback, useEffect, useMemo, useRef, type CSSProperties, type KeyboardEvent, type PointerEvent, type ReactNode } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import {
  rowKey,
  type Category,
  type ListingPos,
  type SampleRow,
  type Sort,
  type SortKey,
} from "../lib/api";
import { bpmText } from "../lib/grid";
import type { ExtraColumn } from "../lib/columns";
import { useFileDrag, type OnDrag } from "../lib/useFileDrag";
import Icon from "./Icon";

export interface SampleListProps {
  /**
   * One slot per match. The app fills it page by page, so a slot can be
   * empty (`undefined`) until the list scrolls near it.
   */
  rows: (SampleRow | undefined)[];
  total: number;
  /** The row with the tempo chosen for it. */
  withChoice: (row: SampleRow) => SampleRow;
  categories: Category[];
  /** Keys of the selected rows and of the focused one, see `rowKey`. */
  selected: Set<string>;
  focusedKey: string | null;
  /** A range or the whole listing is being looked up by the engine. */
  selecting?: boolean;
  sort: Sort;
  loading?: boolean;
  onSortChange: (sort: Sort) => void;
  /** New selection; `focused === null` leaves the focus where it is, and
   * `autoPlay` asks the app to preview the focused sample. */
  onSelect: (selected: Set<string>, focused: SampleRow | null, autoPlay: boolean) => void;
  /** Adds the rows from `from` to `to` to the selection. If `from` is no longer
   * in the listing only `to` is selected, and `onRestart` is called. */
  onSelectRange: (from: ListingPos, to: ListingPos, autoPlay: boolean, onRestart: () => void) => void;
  onSelectAll: () => void;
  /** The selection as of now, or "wait" while it is being looked up. */
  currentSelection: () => Set<string> | "wait";
  /** First and last row index currently rendered; the app loads those rows. */
  onVisibleRange?: (start: number, end: number) => void;
  onCorrect: (sampleId: number, category: string | null) => void;
  onAnalyzeNow: (sampleId: number) => void;
  /** Key of the row that is heard. */
  playingKey?: string | null;
  /** Columns shown besides the usual ones. */
  columns?: ExtraColumn[];
  /** What is filtered by, on the line above the list. */
  children?: ReactNode;
  onStop: () => void;
  /** Starts the native drag of the rows with these keys; the pointer is moving
   * with the button held. */
  onDrag: OnDrag;
  /** Scroll viewport size before layout; used by tests under jsdom. */
  initialRect?: { width: number; height: number };
}

/** The rows are placed by script, so styles.css does not set this. */
export const ROW_HEIGHT = 38;
const NO_COLUMNS: ExtraColumn[] = [];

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
    withChoice,
    categories,
    selected,
    focusedKey,
    selecting,
    sort,
    loading,
    onSortChange,
    onSelect,
    onSelectRange,
    onSelectAll,
    currentSelection,
    onVisibleRange,
    onCorrect,
    onAnalyzeNow,
    playingKey = null,
    columns = NO_COLUMNS,
    children,
    onStop,
    onDrag,
    initialRect,
  } = props;
  const parentRef = useRef<HTMLDivElement>(null);
  const anchorRef = useRef<ListingPos | null>(null);
  const { arm: armDrag, disarm: disarmDrag } = useFileDrag(onDrag);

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
    () => (focusedKey === null ? -1 : rows.findIndex((r) => r && rowKey(r) === focusedKey)),
    [rows, focusedKey],
  );

  const virtualItems = virtualizer.getVirtualItems();
  const firstVisible = virtualItems.length > 0 ? virtualItems[0].index : 0;
  const lastVisible = virtualItems.length > 0 ? virtualItems[virtualItems.length - 1].index : 0;
  useEffect(() => {
    onVisibleRange?.(firstVisible, lastVisible);
  }, [firstVisible, lastVisible, rows.length, onVisibleRange]);

  /** Where the focused row was last seen in this listing: the arrow keys go on
   * from there when a refresh has moved it to a page that is not loaded. */
  const lastFocused = useRef(-1);
  if (rows.length === 0 || focusedKey === null) lastFocused.current = -1;
  else if (focusedIndex >= 0) lastFocused.current = focusedIndex;
  // A new listing (scope, filter, or sort changed) starts from the top.
  const hadRows = useRef(false);
  useEffect(() => {
    if (rows.length > 0 && !hadRows.current && parentRef.current) parentRef.current.scrollTop = 0;
    if (rows.length === 0) {
      anchorRef.current = null;
      disarmDrag();
    }
    hadRows.current = rows.length > 0;
  }, [rows.length, disarmDrag]);

  const selectIndex = useCallback(
    (index: number, mode: "single" | "toggle" | "range", autoPlay: boolean) => {
      const row = rows[index];
      if (!row) return;
      const key = rowKey(row);
      let next: Set<string>;
      if (mode === "toggle") {
        next = new Set(selected);
        if (next.has(key)) next.delete(key);
        else next.add(key);
        anchorRef.current = { index, row };
      } else if (mode === "range" && anchorRef.current !== null) {
        onSelectRange(anchorRef.current, { index, row }, autoPlay, () => {
          anchorRef.current = { index, row };
          disarmDrag();
        });
        return;
      } else {
        next = new Set([key]);
        anchorRef.current = { index, row };
      }
      onSelect(next, row, autoPlay);
    },
    [rows, selected, onSelect, onSelectRange, disarmDrag],
  );

  const handlePointerDown = (index: number) => (e: PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    const target = e.target as HTMLElement;
    if (target.closest("select, button")) return;
    const row = rows[index];
    if (!row) return;
    const toggle = e.metaKey || e.ctrlKey;
    const range = e.shiftKey;
    const key = rowKey(row);
    if (key === playingKey && target.closest(".row-play")) {
      onStop();
      return;
    }
    const selectOnly = (autoPlay: boolean) => {
      anchorRef.current = { index, row };
      onSelect(new Set([key]), row, autoPlay);
    };

    // KTD8: the native drag needs the button held, so it is armed here and
    // started from the first pointer move past the threshold.
    // The whole selection, but only if it turns out to contain this row.
    const wholeSelection = () => {
      const now = currentSelection();
      if (now === "wait") return now;
      return now.has(key) ? [...now] : null;
    };
    if (range) {
      selectIndex(index, "range", false);
      armDrag(e, wholeSelection);
      return;
    }
    if (selecting) {
      // Whether this row belongs to the selection is not known yet, so only a
      // click replaces it.
      if (toggle) selectIndex(index, "toggle", false);
      else armDrag(e, wholeSelection, () => selectOnly(true));
      return;
    }

    const alreadySelected = selected.has(key);
    const inMultiSelection = alreadySelected && selected.size > 1 && !toggle;
    // Selection first so a drag that swallows the click still leaves the
    // row selected and previewed.
    if (toggle) selectIndex(index, "toggle", false);
    else if (!inMultiSelection) selectIndex(index, "single", true);
    else onSelect(selected, row, true);
    // A press inside a multi-selection may start a drag of all of it, so the
    // selection is only reduced to this row once the button is released.
    armDrag(
      e,
      () => (alreadySelected && !toggle ? [...selected] : [key]),
      inMultiSelection ? () => selectOnly(false) : undefined,
    );
  };

  /** Selects a row from the keyboard. Only this scrolls the list: the focused
   * row also moves when rows are loaded or inserted, and following it then
   * would pull the user away from what they are looking at. An index that is
   * not loaded yet is only brought into view, so the app fetches it. */
  const navigate = (index: number, mode: "single" | "range") => {
    virtualizer.scrollToIndex(index, { align: "auto" });
    selectIndex(index, mode, true);
  };

  const handleKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (rows.length === 0) return;
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      const delta = e.key === "ArrowDown" ? 1 : -1;
      // The next row has moved up into the place the focused one left.
      const left = lastFocused.current < 0 ? (delta > 0 ? 0 : rows.length) : lastFocused.current;
      const base = focusedIndex >= 0 ? focusedIndex : delta > 0 ? left - 1 : left;
      const next = Math.min(rows.length - 1, Math.max(0, base + delta));
      navigate(next, e.shiftKey ? "range" : "single");
    } else if (e.key === " ") {
      e.preventDefault();
      onStop();
    } else if (e.key === "Home") {
      e.preventDefault();
      navigate(0, "single");
    } else if (e.key === "End") {
      e.preventDefault();
      navigate(rows.length - 1, "single");
    } else if (e.key === "a" && (e.metaKey || e.ctrlKey)) {
      e.preventDefault();
      onSelectAll();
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

  const shows = (id: ExtraColumn) => columns.includes(id);
  const numbers = columns.filter((id) => id !== "state").length;

  // While a refresh is under way a row can briefly stand in two pages.
  const rendered = new Set<string>();

  return (
    <div
      className={`sample-list${columns.length > 0 ? " with-extras" : ""}`}
      role="table"
      aria-rowcount={rows.length}
      style={{
        "--list-state": shows("state") ? "150px" : "",
        "--list-more": "52px ".repeat(numbers),
        "--list-width": columns.length > 0 ? `${395 + (shows("state") ? 155 : 0) + numbers * 57}px` : "0",
      } as CSSProperties}
    >
      <div className="list-bar">
        {children}
        <span className="sample-list-count">
          {total.toLocaleString("en-US")} samples
          {selected.size > 1 ? ` · ${selected.size.toLocaleString("en-US")} selected` : ""}
          {selecting ? " · selecting…" : ""}
        </span>
      </div>
      <div className="list-table">
        <div className="sample-list-head" role="row">
          <div className="col" />
          <div className="col col-name">{header("name", "Name")}</div>
          <div className="col col-category">{header("category", "Category")}</div>
          {shows("state") && <div className="col col-state">{header("state", "State")}</div>}
          <div className="col col-num">{header("bpm", "BPM")}</div>
          <div className="col col-num">Key</div>
          <div className="col col-num">{header("duration", "Length")}</div>
          {shows("loudness") && <div className="col col-num">{header("loudness", "LUFS")}</div>}
          {shows("brightness") && <div className="col col-num">Bright</div>}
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
                const key = rowKey(row);
                const reactKey = rendered.has(key) ? `${key}#${item.index}` : key;
                rendered.add(key);
                const isSelected = selected.has(key);
                const uncertain = row.state === "analyzed" && row.category === null;
                const { tempo } = withChoice(row);
                const isPlaying = key === playingKey;
                const state = row.state !== "analyzed" && (
                  <>
                    <span className={`badge badge-${row.state}`}>{row.state}</span>
                    {row.state !== "missing" && (
                      <button
                        type="button"
                        className="mini"
                        onClick={() => onAnalyzeNow(row.sampleId)}
                        onPointerDown={(e) => e.stopPropagation()}
                      >
                        {row.state === "failed" ? "retry" : "analyze now"}
                      </button>
                    )}
                  </>
                );
                return (
                  <div
                    key={reactKey}
                    role="row"
                    data-index={item.index}
                    aria-selected={isSelected}
                    className={`sample-row state-${row.state}${isSelected ? " selected" : ""}${
                      key === focusedKey ? " focused" : ""
                    }${isPlaying ? " playing" : ""}`}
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
                    <div className="col row-play">
                      <Icon name={isPlaying ? "stop" : "play"} />
                    </div>
                    <div className="col col-name" title={row.relPath}>
                      {row.name}
                    </div>
                    <div className="col col-category">
                      {!shows("state") && state}
                      {row.state === "analyzed" ? (
                        <select
                          className={uncertain ? "uncertain" : undefined}
                          aria-label={`Category for ${row.name}`}
                          title="Change the category"
                          value={row.category ?? ""}
                          onChange={(e) => onCorrect(row.sampleId, e.target.value === "" ? null : e.target.value)}
                          onPointerDown={(e) => e.stopPropagation()}
                        >
                          <option value="">{uncertain ? "uncertain" : categoryName(categories, row.category)}</option>
                          {categories.map((c) => (
                            <option key={c.id} value={c.id}>
                              {c.name}
                            </option>
                          ))}
                        </select>
                      ) : (
                        <span className="muted">{categoryName(categories, row.category)}</span>
                      )}
                      {row.isLoop && <Icon name="loop" size={14} label="Loop" />}
                    </div>
                    {shows("state") && <div className="col col-state">{state}</div>}
                    <div className="col col-num col-bpm">{tempo && bpmText(tempo.bpm)}</div>
                    <div className="col col-num">{row.key ?? ""}</div>
                    <div className="col col-num">{formatDuration(row.duration)}</div>
                    {shows("loudness") && <div className="col col-num">{formatNumber(row.loudnessLufs, 1)}</div>}
                    {shows("brightness") && <div className="col col-num">{formatNumber(row.brightness)}</div>}
                  </div>
                );
              })}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
