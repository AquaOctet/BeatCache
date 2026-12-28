// Typed wrappers over the Tauri commands in src-tauri/src/commands.rs. The
// frontend keeps its own filter shape (ranges with optional bounds) and this
// module serializes it into the engine's Filter (inclusive tuples, empty
// lists for "no constraint").

import { Channel, invoke } from "@tauri-apps/api/core";

export type UiState = "waiting" | "analyzed" | "failed" | "missing";
export type RootState = "available" | "offline";

export interface Root {
  id: number;
  path: string;
  state: RootState;
}

export interface FolderNode {
  name: string;
  path: string;
  sampleCount: number;
  waiting: number;
  analyzed: number;
  failed: number;
  missing: number;
}

/** The tempo of a loop. */
export interface Tempo {
  bpm: number;
  source: "you" | "name" | "folder" | "length";
  /** The tempo without the owner's choice, and its source. */
  auto: number | null;
  autoSource: "name" | "folder" | "length" | null;
}

export interface SampleRow {
  sampleId: number;
  rootId: number;
  relPath: string;
  name: string;
  state: UiState;
  category: string | null;
  duration: number | null;
  key: string | null;
  loudnessLufs: number | null;
  brightness: number | null;
  isLoop: boolean | null;
  /** Null for one-shots and loops without a usable tempo. */
  tempo: Tempo | null;
}

export interface Page {
  rows: SampleRow[];
  total: number;
}

export interface ListingQuery {
  scope: Scope;
  filter: FilterState;
  sort: Sort;
}

/** A row and where it stands in the listing. */
export interface ListingPos {
  index: number;
  row: SampleRow;
}

/** Same as MAX_FILES in drag.rs, which enforces it. */
export const MAX_DRAG_FILES = 2000;

export interface DragStarted {
  /** Files being dragged; 0 when the press ended before the start. */
  count: number;
  /** Requested files that are not on disk and were left out. */
  skipped: string[];
  /** Loops that could not be rendered and were left out, with the reasons. */
  unreadable?: string[];
  /** The press ended while loops were still being rendered. */
  unfinished?: boolean;
}

/** Lines that Quantize moves hits to; T is for triplets. */
export type QuantizeTo = "1/4" | "1/8" | "1/16" | "1/32" | "1/8T" | "1/16T";

export interface Quantize {
  to: QuantizeTo;
  /** Percent of the way to the line. */
  strength: number;
}

/** A loop's tempo as the player shows it, and the project's. */
export interface LoopTempo {
  bpm: number;
  projectBpm: number;
  /** Whether the pitch goes along with the speed, or stays; "original" keeps
   * the loop's own tempo, for one that is only quantized. */
  mode: "original" | "repitch" | "stretch";
  /** Neither taken for a loop nor whole bars long by its name. */
  oneShot: boolean;
  quantize?: Quantize;
}

/** How a sample is played. */
export interface Heard {
  /** Null plays it as it is. */
  tempo: LoopTempo | null;
  repeat: boolean;
}

/** A sample that has started to play. */
export interface Started {
  /** Where, as a fraction of its length. */
  at: number;
  /** What one time through takes; null when the file does not tell. */
  seconds: number | null;
  /** The part of its length that passes in a second; 0 when the file does not
   * tell. */
  speed: number;
}

/** How loops are dragged. */
export interface DragProject {
  bpm: number;
  mode: LoopTempo["mode"];
  quantize?: Quantize;
  /** The tempos chosen in this session, by sample; null is the automatic one. */
  choices: Record<number, number | null>;
}

export interface ScopeSummary {
  total: number;
  analyzed: number;
}

export interface SimilarRow {
  row: SampleRow;
  distance: number;
}

export interface SimilarResult {
  neighbors: SimilarRow[];
  excludedWithoutVector: number;
}

export interface SampleDetail {
  sampleId: number;
  state: UiState;
  hasVector: boolean;
  failureReason: string | null;
  predictedCategory: string | null;
  categoryConfidence: number | null;
  correctedCategory: string | null;
  uncertain: boolean;
}

export interface FailedSample {
  sampleId: number;
  rootId: number | null;
  relPath: string | null;
  reason: string;
}

export interface Category {
  id: string;
  name: string;
}

export interface RootProgress {
  root: number;
  waiting: number;
  done: number;
  failed: number;
  /** Samples waiting for this offline root to return; the counts above are
   * zero meanwhile. */
  offlineWaiting: number;
  /** All samples in this offline root, analyzed ones included. */
  offlineTotal: number;
}

export type ScanEvent =
  | {
      type: "rootReconciled";
      root: number;
      state: RootState;
      seen: number;
      added: number;
      changed: number;
      moved: number;
      missing: number;
    }
  | { type: "rootState"; root: number; state: RootState }
  | { type: "changed"; roots: number[]; files: number }
  | { type: "error"; root: number | null; message: string };

export type ProgressEvent =
  /** `predictions` changes when categories were recomputed library-wide. */
  | { kind: "progress"; roots: RootProgress[]; predictions: number }
  | { kind: "scan"; events: ScanEvent[] };

/** `root === null` is the whole library; `folder === null` the whole root. */
export interface Scope {
  root: number | null;
  folder: string | null;
}

export interface Range {
  min: number | null;
  max: number | null;
}

/** Filter state as the FilterBar edits it (R13, R16). */
export interface FilterState {
  text: string;
  categories: string[];
  isLoop: boolean | null;
  bpm: Range;
  keys: string[];
  duration: Range;
  loudness: Range;
  showMissing: boolean;
}

export const emptyRange: Range = { min: null, max: null };

export const emptyFilter: FilterState = {
  text: "",
  categories: [],
  isLoop: null,
  bpm: emptyRange,
  keys: [],
  duration: emptyRange,
  loudness: emptyRange,
  showMissing: false,
};

export type SortKey = "path" | "name" | "duration" | "bpm" | "loudness" | "category" | "state";

export interface Sort {
  key: SortKey;
  descending: boolean;
}

/** The engine-side filter shape (commands.rs `FilterDto`). */
export interface EngineFilter {
  categories: string[];
  isLoop: boolean | null;
  bpm: [number, number] | null;
  keys: string[];
  duration: [number, number] | null;
  loudness: [number, number] | null;
  text: string | null;
  showMissing: boolean;
}

// Open-ended bounds become wide inclusive tuples (JSON cannot carry Infinity).
const BOUNDS = {
  bpm: [0, 10_000],
  duration: [0, 1e9],
  loudness: [-200, 100],
} as const;

function rangeTuple(r: Range, bounds: readonly [number, number]): [number, number] | null {
  if (r.min === null && r.max === null) return null;
  return [r.min ?? bounds[0], r.max ?? bounds[1]];
}

export function toEngineFilter(f: FilterState): EngineFilter {
  const text = f.text.trim();
  return {
    categories: [...f.categories],
    isLoop: f.isLoop,
    bpm: rangeTuple(f.bpm, BOUNDS.bpm),
    keys: [...f.keys],
    duration: rangeTuple(f.duration, BOUNDS.duration),
    loudness: rangeTuple(f.loudness, BOUNDS.loudness),
    text: text.length > 0 ? text : null,
    showMissing: f.showMissing,
  };
}

export function isFilterActive(f: FilterState): boolean {
  return (
    f.text.trim() !== "" ||
    f.categories.length > 0 ||
    f.isLoop !== null ||
    f.keys.length > 0 ||
    f.bpm.min !== null ||
    f.bpm.max !== null ||
    f.duration.min !== null ||
    f.duration.max !== null ||
    f.loudness.min !== null ||
    f.loudness.max !== null
  );
}

const toKeys = (paths: [number, string][]) => paths.map(([rootId, relPath]) => rowKey({ rootId, relPath }));

export const api = {
  engineVersion: () => invoke<string>("engine_version"),
  /** The version in tauri.conf.json, which the installers carry. */
  appVersion: () => invoke<string>("plugin:app|version"),

  addRoot: (path: string) => invoke<Root>("add_root", { path }),
  removeRoot: (root: number) => invoke<void>("remove_root", { root }),
  listRoots: () => invoke<Root[]>("list_roots"),
  rescanRoot: (root: number) => invoke<void>("rescan_root", { root }),
  rescanAll: () => invoke<void>("rescan_all"),

  folderTree: (root: number, prefix: string | null) =>
    invoke<FolderNode[]>("folder_tree", { root, prefix }),

  search: (scope: Scope, filter: FilterState, sort: Sort, offset: number, limit: number) =>
    invoke<Page>("search", { scope, filter: toEngineFilter(filter), sort, offset, limit }),

  /** Keys (see `rowKey`) of every row of the listing. */
  listingAll: async ({ scope, filter, sort }: ListingQuery) =>
    toKeys(await invoke<[number, string][]>("listing_all", { scope, filter: toEngineFilter(filter), sort })),

  /** Keys of every row from `from` to `to`; null when one of them is gone. */
  listingRange: async ({ scope, filter, sort }: ListingQuery, from: ListingPos, to: ListingPos) => {
    const pos = ({ index, row }: ListingPos) => ({ index, root: row.rootId, relPath: row.relPath });
    const paths = await invoke<[number, string][] | null>("listing_range", {
      scope,
      filter: toEngineFilter(filter),
      sort,
      from: pos(from),
      to: pos(to),
    });
    return paths && toKeys(paths);
  },

  /** Those of `keys` that are not in the listing (any more). */
  listingGone: ({ scope, filter }: ListingQuery, keys: string[]) =>
    invoke<string[]>("listing_gone", { scope, filter: toEngineFilter(filter), keys }),

  scopeSummary: (scope: Scope) => invoke<ScopeSummary>("scope_summary", { scope }),

  similar: (reference: number, scope: Scope, k: number) =>
    invoke<SimilarResult | null>("similar", { reference, scope, k }),

  sampleDetail: (sample: number) => invoke<SampleDetail | null>("sample_detail", { sample }),
  failedSamples: (limit: number) => invoke<FailedSample[]>("failed_samples", { limit }),

  /** Plays a sample; `start` is a fraction of its length in 0..1. Null when
   * another call came before it could start. */
  play: (sample: number, start = 0, heard?: Heard) =>
    invoke<Started | null>("play", { sample, start, ...(heard && { heard }) }),
  /** Changes how the playing sample is heard, from where it is by then; null
   * when it is not playing any more. */
  changeHeard: (sample: number, heard: Heard) => invoke<Started | null>("change_heard", { sample, heard }),
  /** Renders a loop ahead of time; a later call ends this one. */
  prepareLoop: (sample: number, tempo: LoopTempo) => invoke<void>("prepare_loop", { sample, tempo }),
  cancelPrepare: () => invoke<void>("cancel_prepare"),
  stop: () => invoke<void>("stop"),
  /** A factor in 0..1. */
  setVolume: (volume: number) => invoke<void>("set_volume", { volume }),
  /** The highest peaks, left and right, since the last call; 1 is full scale. */
  takePeaks: () => invoke<[number, number]>("take_peaks"),
  playerState: () => invoke<{ playing: string | null }>("player_state"),
  /** Where the hits start that Quantize moves, as fractions of the length. */
  hits: (sample: number) => invoke<number[]>("hits", { sample }),
  peaks: (sample: number, width: number) => invoke<[number, number][]>("peaks", { sample, width }),

  categories: () => invoke<Category[]>("categories"),
  correctCategory: (sample: number, category: string | null) =>
    invoke<boolean>("correct_category", { sample, category }),
  /** The owner's tempo for a loop; null goes back to the automatic one. */
  correctBpm: (sample: number, bpm: number | null) => invoke<void>("correct_bpm", { sample, bpm }),
  retrain: () => invoke<void>("retrain"),
  analyzeNow: (sample: number) => invoke<void>("analyze_now", { sample }),

  /** Native drag-out (KTD8): call synchronously from a pointer-down handler. */
  startDrag: (paths: string[], press: number, project?: DragProject) =>
    invoke<DragStarted>("start_drag", { paths, press, ...(project && { project }) }),
  /** The press has ended: a drag of it that has not started yet must not. */
  cancelDrag: (press: number) => invoke<void>("cancel_drag", { press }),

  subscribeProgress: (onEvent: (event: ProgressEvent) => void) => {
    const channel = new Channel<ProgressEvent>();
    channel.onmessage = onEvent;
    return invoke<void>("subscribe_progress", { channel });
  },
};

/** What identifies a row: its file path. Identical files in two folders are
 * two rows that share one `sampleId`. */
export function rowKey(row: Pick<SampleRow, "rootId" | "relPath">): string {
  return `${row.rootId}/${row.relPath}`;
}

/** Absolute path of the row with this key; null when its root is gone. */
export function keyPath(roots: Map<number, Root>, key: string): string | null {
  const slash = key.indexOf("/");
  return absolutePath(roots, { rootId: Number(key.slice(0, slash)), relPath: key.slice(slash + 1) });
}

/** Absolute path of a row, for drag-out; roots store forward slashes. */
export function absolutePath(roots: Map<number, Root>, row: Pick<SampleRow, "rootId" | "relPath">): string | null {
  const root = roots.get(row.rootId);
  if (!root) return null;
  const base = root.path.endsWith("/") ? root.path.slice(0, -1) : root.path;
  return `${base}/${row.relPath}`;
}
