// App shell: left folder tree, top filter bar, center virtualized list,
// bottom waveform, right similar panel, footer progress. Filters live here so
// they persist across folder and root changes (R13, AE3).

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  api,
  emptyFilter,
  type Category,
  type FilterState,
  type ProgressEvent,
  type Root,
  type RootProgress,
  type SampleRow,
  type Scope,
  type ScopeSummary,
  type Sort,
} from "./lib/api";
import FolderTree from "./components/FolderTree";
import FilterBar from "./components/FilterBar";
import SampleList from "./components/SampleList";
import Waveform from "./components/Waveform";
import SimilarPanel from "./components/SimilarPanel";
import ProgressBar from "./components/ProgressBar";

/** Rows per page; pages load on demand as the list scrolls to them. */
const PAGE = 200;
/** Minimum spacing between list refreshes driven by engine events. */
const REFRESH_MS = 2000;
/** Quiet time before loading the pages scrolled to, so a scrollbar drag
 * across a large library does not query every page it passes. */
const SCROLL_SETTLE_MS = 80;
/** Minimum spacing between folder tree refreshes driven by engine events. */
const TREE_REFRESH_MS = 5000;
/** Debounce for text typed into the filter bar. */
const TEXT_DEBOUNCE_MS = 150;

function useDebounced<T>(value: T, ms: number): T {
  const [v, setV] = useState(value);
  useEffect(() => {
    const t = setTimeout(() => setV(value), ms);
    return () => clearTimeout(t);
  }, [value, ms]);
  return v;
}

export default function App() {
  const [roots, setRoots] = useState<Root[]>([]);
  const [categories, setCategories] = useState<Category[]>([]);
  const [scope, setScope] = useState<Scope>({ root: null, folder: null });
  const [filter, setFilter] = useState<FilterState>(emptyFilter);
  const [sort, setSort] = useState<Sort>({ key: "path", descending: false });
  /** Sparse: one slot per match in the scope, filled page by page. */
  const [rows, setRows] = useState<SampleRow[]>([]);
  const [total, setTotal] = useState(0);
  const [loading, setLoading] = useState(false);
  const [summary, setSummary] = useState<ScopeSummary | null>(null);
  const [selected, setSelected] = useState<Set<number>>(new Set());
  const [focusedId, setFocusedId] = useState<number | null>(null);
  /** The focused row when it came from outside the list (similar panel). */
  const [focusedFallback, setFocusedFallback] = useState<SampleRow | null>(null);
  const [playingId, setPlayingId] = useState<number | null>(null);
  /** Where and when the current playback started, for the playhead. */
  const [playback, setPlayback] = useState<{ sampleId: number; start: number; at: number } | null>(null);
  const [progress, setProgress] = useState<RootProgress[]>([]);
  const [lastError, setLastError] = useState<string | null>(null);
  const [retrainSuggested, setRetrainSuggested] = useState(false);
  const [retraining, setRetraining] = useState(false);
  const lastPredictions = useRef<number | null>(null);
  const [listTick, setListTick] = useState(0);
  const [treeTick, setTreeTick] = useState(0);

  const rootsMap = useMemo(() => new Map(roots.map((r) => [r.id, r])), [roots]);
  const queryFilter = useDebounced(filter, TEXT_DEBOUNCE_MS);
  /** Bumped whenever scope, filter, or sort change; stale pages are dropped. */
  const generation = useRef(0);
  const query = useRef({ scope, filter: queryFilter, sort });
  query.current = { scope, filter: queryFilter, sort };
  /** Pages whose rows are current, and pages being fetched. */
  const freshPages = useRef(new Set<number>());
  const inflightPages = useRef(new Set<number>());
  const visibleRange = useRef({ start: 0, end: 0 });
  const knownTotal = useRef(0);
  const scrollTimer = useRef<ReturnType<typeof setTimeout> | null>(null);

  const loadRoots = useCallback(async () => {
    try {
      setRoots(await api.listRoots());
    } catch (e) {
      setLastError(String(e));
    }
  }, []);

  // Throttled refresh of the list and tree on engine events.
  const refreshTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const lastRefresh = useRef(0);
  const treeTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const lastTreeRefresh = useRef(0);
  const scheduleRefresh = useCallback(() => {
    if (!refreshTimer.current) {
      const wait = Math.max(0, REFRESH_MS - (Date.now() - lastRefresh.current));
      refreshTimer.current = setTimeout(() => {
        refreshTimer.current = null;
        lastRefresh.current = Date.now();
        setListTick((t) => t + 1);
      }, wait);
    }
    if (!treeTimer.current) {
      const wait = Math.max(0, TREE_REFRESH_MS - (Date.now() - lastTreeRefresh.current));
      treeTimer.current = setTimeout(() => {
        treeTimer.current = null;
        lastTreeRefresh.current = Date.now();
        setTreeTick((t) => t + 1);
      }, wait);
    }
  }, []);

  useEffect(() => {
    void loadRoots();
    api.categories().then(setCategories).catch(() => setCategories([]));
  }, [loadRoots]);

  // Progress + scanner events from the engine (one channel, KTD12).
  useEffect(() => {
    let live = true;
    const onEvent = (ev: ProgressEvent) => {
      if (!live) return;
      if (ev.kind === "progress") {
        // A new category head changes categories but no counts.
        if (lastPredictions.current !== null && lastPredictions.current !== ev.predictions) scheduleRefresh();
        lastPredictions.current = ev.predictions;
        setProgress((prev) => {
          const changed =
            prev.length !== ev.roots.length ||
            prev.some((p, i) => {
              const n = ev.roots[i];
              return !n || p.root !== n.root || p.waiting !== n.waiting || p.done !== n.done || p.failed !== n.failed;
            });
          if (changed) scheduleRefresh();
          return changed ? ev.roots : prev;
        });
      } else {
        let rootsChanged = false;
        for (const e of ev.events) {
          if (e.type === "rootState" || e.type === "rootReconciled") rootsChanged = true;
          if (e.type === "error") setLastError(e.message);
        }
        if (rootsChanged) void loadRoots();
        scheduleRefresh();
      }
    };
    api.subscribeProgress(onEvent).catch((e) => live && setLastError(String(e)));
    return () => {
      live = false;
      if (refreshTimer.current) clearTimeout(refreshTimer.current);
      refreshTimer.current = null;
      if (treeTimer.current) clearTimeout(treeTimer.current);
      treeTimer.current = null;
    };
  }, [loadRoots, scheduleRefresh]);

  // Fetches one page and writes it into its slots. The list keeps whatever
  // it already shows until the page arrives, so a refresh never blanks or
  // shrinks it.
  const fetchPage = useCallback(async (page: number) => {
    const gen = generation.current;
    const key = page;
    if (inflightPages.current.has(key)) return;
    inflightPages.current.add(key);
    try {
      const q = query.current;
      const res = await api.search(q.scope, q.filter, q.sort, page * PAGE, PAGE);
      if (gen !== generation.current) return;
      freshPages.current.add(page);
      knownTotal.current = res.total;
      setTotal(res.total);
      setRows((prev) => {
        const next = prev.slice(0, res.total);
        next.length = res.total;
        res.rows.forEach((row, i) => {
          if (page * PAGE + i < res.total) next[page * PAGE + i] = row;
        });
        return next;
      });
    } catch (e) {
      if (gen === generation.current) setLastError(String(e));
    } finally {
      // A page fetched for an older query must not block the same page
      // number of the current one.
      if (gen === generation.current) inflightPages.current.delete(key);
    }
  }, []);

  /** Loads the pages covering the visible rows (plus one either side). */
  const ensureVisiblePages = useCallback(() => {
    const { start, end } = visibleRange.current;
    const lastPage = Math.max(0, Math.ceil(knownTotal.current / PAGE) - 1);
    const first = Math.min(lastPage, Math.max(0, Math.floor(start / PAGE) - 1));
    const last = Math.min(lastPage, Math.floor(Math.max(end, 0) / PAGE) + 1);
    for (let page = first; page <= last; page++) {
      if (!freshPages.current.has(page)) void fetchPage(page);
    }
  }, [fetchPage]);

  const onVisibleRange = useCallback(
    (start: number, end: number) => {
      visibleRange.current = { start, end };
      if (scrollTimer.current) clearTimeout(scrollTimer.current);
      scrollTimer.current = setTimeout(() => {
        scrollTimer.current = null;
        ensureVisiblePages();
      }, SCROLL_SETTLE_MS);
    },
    [ensureVisiblePages],
  );

  // A new scope, filter, or sort starts the listing over from the top.
  useEffect(() => {
    generation.current += 1;
    const gen = generation.current;
    freshPages.current = new Set();
    inflightPages.current = new Set();
    visibleRange.current = { start: 0, end: 0 };
    knownTotal.current = 0;
    setRows([]);
    setTotal(0);
    setLoading(true);
    fetchPage(0).finally(() => {
      if (gen === generation.current) setLoading(false);
    });
  }, [scope, queryFilter, sort, fetchPage]);

  // Engine events: refresh the rows on screen in place. Pages off screen are
  // only marked stale and reload when scrolled back to.
  useEffect(() => {
    if (listTick === 0) return;
    freshPages.current = new Set();
    ensureVisiblePages();
  }, [listTick, ensureVisiblePages]);

  useEffect(() => {
    let cancelled = false;
    api
      .scopeSummary(scope)
      .then((s) => !cancelled && setSummary(s))
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [scope, listTick]);

  // Poll the player while something is playing so the stop button and
  // waveform colour follow one-shots to their end.
  useEffect(() => {
    if (playingId === null) return;
    const t = setInterval(() => {
      api
        .playerState()
        .then((s) => {
          if (s.playing === null) {
            setPlayingId(null);
            setPlayback(null);
          }
        })
        .catch(() => {});
    }, 500);
    return () => clearInterval(t);
  }, [playingId]);

  const play = useCallback((sampleId: number, start = 0) => {
    setPlayingId(sampleId);
    setPlayback({ sampleId, start, at: performance.now() });
    api.play(sampleId, start).catch((e) => {
      setPlayingId(null);
      setPlayback(null);
      setLastError(String(e));
    });
  }, []);

  const stop = useCallback(() => {
    setPlayingId(null);
    setPlayback(null);
    api.stop().catch(() => {});
  }, []);

  const onSelect = useCallback(
    (next: Set<number>, focused: number | null, autoPlay: boolean) => {
      setSelected(next);
      setFocusedId(focused);
      if (autoPlay && focused !== null) play(focused);
    },
    [play],
  );

  const onSelectScope = useCallback((next: Scope) => {
    setScope(next);
  }, []);

  const onCorrect = useCallback(async (sampleId: number, category: string | null) => {
    try {
      const suggest = await api.correctCategory(sampleId, category);
      setRetrainSuggested(suggest);
      // `map` skips the unloaded slots of the sparse list.
      setRows((prev) => prev.map((r) => (r.sampleId === sampleId ? { ...r, category } : r)));
    } catch (e) {
      setLastError(String(e));
    }
  }, []);

  const onRetrain = useCallback(async () => {
    setRetraining(true);
    try {
      await api.retrain();
      setRetrainSuggested(false);
      setListTick((t) => t + 1);
    } catch (e) {
      setLastError(String(e));
    } finally {
      setRetraining(false);
    }
  }, []);

  const onAnalyzeNow = useCallback((sampleId: number) => {
    api.analyzeNow(sampleId).catch((e) => setLastError(String(e)));
  }, []);

  const onAddRoot = useCallback(
    async (path: string) => {
      const root = await api.addRoot(path);
      await loadRoots();
      setScope({ root: root.id, folder: null });
    },
    [loadRoots],
  );

  const onRemoveRoot = useCallback(
    async (root: number) => {
      try {
        await api.removeRoot(root);
      } catch (e) {
        setLastError(String(e));
      }
      await loadRoots();
      setScope((s) => (s.root === root ? { root: null, folder: null } : s));
      setListTick((t) => t + 1);
    },
    [loadRoots],
  );

  const onRescanRoot = useCallback(async (root: number) => {
    try {
      await api.rescanRoot(root);
    } catch (e) {
      setLastError(String(e));
    }
  }, []);

  const focused = useMemo(() => {
    if (focusedId === null) return null;
    const inList = rows.find((r) => r?.sampleId === focusedId);
    if (inList) return inList;
    return focusedFallback && focusedFallback.sampleId === focusedId ? focusedFallback : null;
  }, [rows, focusedId, focusedFallback]);

  return (
    <div className="app">
      <FolderTree
        roots={roots}
        scope={scope}
        refreshTick={treeTick}
        onSelectScope={onSelectScope}
        onAddRoot={onAddRoot}
        onRemoveRoot={onRemoveRoot}
        onRescanRoot={onRescanRoot}
      />
      <main className="center">
        <FilterBar filter={filter} categories={categories} summary={summary} onChange={setFilter} />
        {retrainSuggested && (
          <div className="banner">
            Enough corrections have accumulated to improve predictions.{" "}
            <button type="button" className="mini" onClick={onRetrain} disabled={retraining}>
              {retraining ? "Retraining…" : "Retrain now"}
            </button>
          </div>
        )}
        <SampleList
          rows={rows}
          total={total}
          categories={categories}
          roots={rootsMap}
          selected={selected}
          focusedId={focusedId}
          sort={sort}
          loading={loading}
          onSortChange={setSort}
          onSelect={onSelect}
          onVisibleRange={onVisibleRange}
          onCorrect={onCorrect}
          onAnalyzeNow={onAnalyzeNow}
          onRetrain={onRetrain}
          retraining={retraining}
          onStop={stop}
        />
        <Waveform
          sample={focused}
          playing={playingId !== null && playingId === focusedId}
          playback={playback !== null && playback.sampleId === focusedId ? playback : null}
          onPlay={play}
          onStop={stop}
        />
      </main>
      <SimilarPanel
        reference={focused}
        scope={scope}
        roots={rootsMap}
        refreshTick={listTick}
        onPreview={(row) => {
          setFocusedFallback(row);
          setFocusedId(row.sampleId);
          setSelected(new Set([row.sampleId]));
          play(row.sampleId);
        }}
        onAnalyzeNow={onAnalyzeNow}
      />
      <ProgressBar progress={progress} roots={rootsMap} lastError={lastError} />
    </div>
  );
}
