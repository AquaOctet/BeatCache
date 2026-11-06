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

/** Rows fetched per page while filling the list in the background. */
const PAGE = 1000;
/** Minimum spacing between list/tree refreshes driven by engine events. */
const REFRESH_MS = 2000;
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
  const [rows, setRows] = useState<SampleRow[]>([]);
  const [total, setTotal] = useState(0);
  const [loading, setLoading] = useState(false);
  const [summary, setSummary] = useState<ScopeSummary | null>(null);
  const [selected, setSelected] = useState<Set<number>>(new Set());
  const [focusedId, setFocusedId] = useState<number | null>(null);
  /** The focused row when it came from outside the list (similar panel). */
  const [focusedFallback, setFocusedFallback] = useState<SampleRow | null>(null);
  const [playingId, setPlayingId] = useState<number | null>(null);
  const [progress, setProgress] = useState<RootProgress[]>([]);
  const [lastError, setLastError] = useState<string | null>(null);
  const [retrainSuggested, setRetrainSuggested] = useState(false);
  const [listTick, setListTick] = useState(0);
  const [treeTick, setTreeTick] = useState(0);

  const rootsMap = useMemo(() => new Map(roots.map((r) => [r.id, r])), [roots]);
  const queryFilter = useDebounced(filter, TEXT_DEBOUNCE_MS);
  const requestId = useRef(0);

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
  const scheduleRefresh = useCallback(() => {
    if (refreshTimer.current) return;
    const wait = Math.max(0, REFRESH_MS - (Date.now() - lastRefresh.current));
    refreshTimer.current = setTimeout(() => {
      refreshTimer.current = null;
      lastRefresh.current = Date.now();
      setListTick((t) => t + 1);
      setTreeTick((t) => t + 1);
    }, wait);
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
    };
  }, [loadRoots, scheduleRefresh]);

  // Load the listing: first page at once, the rest in the background.
  useEffect(() => {
    const id = ++requestId.current;
    let cancelled = false;
    setLoading(true);
    (async () => {
      try {
        const first = await api.search(scope, queryFilter, sort, 0, PAGE);
        if (cancelled || id !== requestId.current) return;
        setRows(first.rows);
        setTotal(first.total);
        setLoading(false);
        let acc = first.rows;
        while (acc.length < first.total) {
          const page = await api.search(scope, queryFilter, sort, acc.length, PAGE);
          if (cancelled || id !== requestId.current) return;
          if (page.rows.length === 0) break;
          acc = acc.concat(page.rows);
          setRows(acc);
        }
      } catch (e) {
        if (!cancelled && id === requestId.current) {
          setLastError(String(e));
          setLoading(false);
        }
      }
    })();
    api
      .scopeSummary(scope)
      .then((s) => !cancelled && setSummary(s))
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [scope, queryFilter, sort, listTick]);

  // Poll the player while something is playing so the stop button and
  // waveform colour follow one-shots to their end.
  useEffect(() => {
    if (playingId === null) return;
    const t = setInterval(() => {
      api
        .playerState()
        .then((s) => {
          if (s.playing === null) setPlayingId(null);
        })
        .catch(() => {});
    }, 500);
    return () => clearInterval(t);
  }, [playingId]);

  const play = useCallback((sampleId: number) => {
    setPlayingId(sampleId);
    api.play(sampleId).catch((e) => {
      setPlayingId(null);
      setLastError(String(e));
    });
  }, []);

  const stop = useCallback(() => {
    setPlayingId(null);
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
      setRows((prev) => prev.map((r) => (r.sampleId === sampleId ? { ...r, category } : r)));
    } catch (e) {
      setLastError(String(e));
    }
  }, []);

  const onRetrain = useCallback(async () => {
    try {
      await api.retrain();
      setRetrainSuggested(false);
      setListTick((t) => t + 1);
    } catch (e) {
      setLastError(String(e));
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
    const inList = rows.find((r) => r.sampleId === focusedId);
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
            <button type="button" className="mini" onClick={onRetrain}>
              Retrain now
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
          onCorrect={onCorrect}
          onAnalyzeNow={onAnalyzeNow}
          onRetrain={onRetrain}
          onStop={stop}
        />
        <Waveform sample={focused} playing={playingId !== null && playingId === focusedId} onPlay={play} onStop={stop} />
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
