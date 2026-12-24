// Folder tree (R12, R22): roots with an availability badge and add / remove /
// rescan controls, lazily expanded folders with sample and state counts, and
// an offline banner when any root is unreachable (AE9).

import { useCallback, useEffect, useRef, useState } from "react";
import { homeDir } from "@tauri-apps/api/path";
import { message, open } from "@tauri-apps/plugin-dialog";
import Icon from "./Icon";
import { api, type FolderNode, type Root, type Scope } from "../lib/api";

export interface FolderTreeProps {
  roots: Root[];
  /** Samples in each root, once known. */
  counts?: Map<number, number>;
  scope: Scope;
  /** Bumped by the app whenever the scanner reports changes. */
  refreshTick: number;
  onSelectScope: (scope: Scope) => void;
  onAddRoot: (path: string) => Promise<void>;
  onRemoveRoot: (root: number) => Promise<void>;
  onRescanRoot: (root: number) => Promise<void>;
}

const REMOVE = "Remove folder";

/**
 * Asks before a root is removed; anything but the Remove button means no.
 * `window.confirm` cannot be used: the dialog plugin replaces it with an async
 * function, whose promise is always truthy. `ask` and `confirm` of the plugin
 * make their first button the default, so Return would remove. Here that is
 * "Keep folder", and closing the dialog counts as "Cancel".
 *
 * The path goes in the title: on Linux the plugin's dialog library passes the
 * body to GTK as a printf format, so a "%" in it would garble it or crash.
 */
async function confirmRemoval(path: string): Promise<boolean> {
  try {
    const answer = await message(
      "The analysis of the samples in this folder and your category corrections for them will be deleted. " +
        "This cannot be undone. The audio files stay on disk.",
      {
        title: `Remove “${path}” from the library?`,
        kind: "warning",
        buttons: { yes: "Keep folder", no: REMOVE, cancel: "Cancel" },
      },
    );
    return answer === REMOVE;
  } catch (e) {
    console.warn("could not ask before removing a folder", e);
    return false;
  }
}

function Counts({ n }: { n: { sampleCount: number; waiting: number; failed: number; missing: number } }) {
  return (
    <span className="counts">
      <span title="samples">{n.sampleCount.toLocaleString("en-US")}</span>
      {n.waiting > 0 && (
        <span className="badge badge-waiting" title="waiting for analysis">
          {n.waiting}
        </span>
      )}
      {n.failed > 0 && (
        <span className="badge badge-failed" title="failed">
          {n.failed}
        </span>
      )}
      {n.missing > 0 && (
        <span className="badge badge-missing" title="missing on disk">
          {n.missing}
        </span>
      )}
    </span>
  );
}

function FolderBranch({
  root,
  prefix,
  scope,
  refreshTick,
  onSelectScope,
  depth,
}: {
  root: number;
  prefix: string | null;
  scope: Scope;
  refreshTick: number;
  onSelectScope: (scope: Scope) => void;
  depth: number;
}) {
  const [nodes, setNodes] = useState<FolderNode[]>([]);
  const [expanded, setExpanded] = useState<Set<string>>(new Set());

  useEffect(() => {
    let live = true;
    api
      .folderTree(root, prefix)
      .then((n) => live && setNodes(n))
      .catch(() => live && setNodes([]));
    return () => {
      live = false;
    };
  }, [root, prefix, refreshTick]);

  if (nodes.length === 0) return null;
  return (
    <ul className="folder-list" role="group">
      {nodes.map((n) => {
        const active = scope.root === root && scope.folder === n.path;
        const isOpen = expanded.has(n.path);
        return (
          <li key={n.path}>
            <div
              className={`tree-row folder${active ? " active" : ""}`}
              style={{ paddingLeft: 4 + depth * 14 }}
              role="treeitem"
              aria-selected={active}
              aria-expanded={isOpen}
            >
              <button
                type="button"
                className="disclosure"
                aria-label={isOpen ? `Collapse ${n.name}` : `Expand ${n.name}`}
                onClick={() =>
                  setExpanded((prev) => {
                    const next = new Set(prev);
                    if (next.has(n.path)) next.delete(n.path);
                    else next.add(n.path);
                    return next;
                  })
                }
              >
                <Icon name={isOpen ? "down" : "right"} size={14} />
              </button>
              <span className="tree-label" onClick={() => onSelectScope({ root, folder: n.path })}>
                {n.name}
              </span>
              <Counts n={n} />
            </div>
            {isOpen && (
              <FolderBranch
                root={root}
                prefix={n.path}
                scope={scope}
                refreshTick={refreshTick}
                onSelectScope={onSelectScope}
                depth={depth + 1}
              />
            )}
          </li>
        );
      })}
    </ul>
  );
}

export default function FolderTree({
  roots,
  counts,
  scope,
  refreshTick,
  onSelectScope,
  onAddRoot,
  onRemoveRoot,
  onRescanRoot,
}: FolderTreeProps) {
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const asking = useRef(false);

  const removeRoot = async (root: Root) => {
    if (asking.current) return;
    asking.current = true;
    const yes = await confirmRemoval(root.path);
    asking.current = false;
    if (yes) await onRemoveRoot(root.id);
  };

  const pickRoot = useCallback(async () => {
    setError(null);
    try {
      // GTK opens on "Recent", where no folder can be chosen; macOS remembers
      // the last folder by itself.
      const defaultPath = navigator.userAgent.includes("Linux") ? await homeDir() : undefined;
      const picked = await open({ directory: true, multiple: false, title: "Add a sample root", defaultPath });
      if (typeof picked !== "string") return;
      setBusy(true);
      await onAddRoot(picked);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }, [onAddRoot]);

  const offline = roots.filter((r) => r.state === "offline");

  return (
    <nav className="folder-tree" aria-label="Library">
      <div className="tree-header">
        <h2>Folders</h2>
        <button type="button" className="quiet icon-button" onClick={pickRoot} disabled={busy} aria-label="Add folder" title="Add a folder with samples">
          <Icon name="plus" />
        </button>
      </div>
      {error && <div className="banner error">{error}</div>}
      {offline.length > 0 && (
        <div className="banner offline" role="status">
          {offline.length === 1
            ? "1 folder is offline. Its samples are hidden until it is back; nothing was deleted. If you emptied it on purpose, you can remove it."
            : `${offline.length} folders are offline. Their samples are hidden until they are back; nothing was deleted. If you emptied one on purpose, you can remove it.`}
        </div>
      )}
      {roots.length === 0 && <div className="empty">Add a folder with samples to start.</div>}
      <ul className="root-list" role="tree">
        {roots.length > 1 && (
          <li>
            <div className={`tree-row all${scope.root === null ? " active" : ""}`} role="treeitem" aria-selected={scope.root === null}>
              <span className="tree-label" onClick={() => onSelectScope({ root: null, folder: null })}>
                All folders
              </span>
            </div>
          </li>
        )}
        {roots.map((r) => {
          const everything = scope.root === null && roots.length === 1;
          const active = (scope.root === r.id || everything) && scope.folder === null;
          const name = r.path.replace(/\/+$/, "").split("/").pop() || r.path;
          return (
            <li key={r.id} className={`root root-${r.state}`}>
              <div className={`tree-row root-row${active ? " active" : ""}`} role="treeitem" aria-selected={active}>
                <span className="tree-label" title={r.path} onClick={() => onSelectScope({ root: r.id, folder: null })}>
                  {name}
                </span>
                {r.state === "offline" && <span className="badge badge-offline">offline</span>}
                {r.state !== "offline" && counts?.has(r.id) && (
                  <span className="counts root-count">{counts.get(r.id)?.toLocaleString("en-US")}</span>
                )}
                <span className="root-actions">
                  <button type="button" className="mini" title="Rescan this root" onClick={() => onRescanRoot(r.id)}>
                    rescan
                  </button>
                  <button
                    type="button"
                    className="mini danger"
                    title="Remove this root from the library"
                    onClick={() => void removeRoot(r)}
                  >
                    remove
                  </button>
                </span>
              </div>
              {r.state !== "offline" && (
                <FolderBranch
                  root={r.id}
                  prefix={null}
                  scope={scope}
                  refreshTick={refreshTick}
                  onSelectScope={onSelectScope}
                  depth={1}
                />
              )}
            </li>
          );
        })}
      </ul>
    </nav>
  );
}
