// U2 drag-out spike (KTD8). Throwaway: proves a native OS file drag started
// from this window lands in Ableton Live. Delete when U11 ships the real
// drag surface.
//
// Every drag is started synchronously inside onPointerDown. Fixture paths and
// the icon are resolved on mount so no await sits between the pointer event
// and the native drag call (macOS needs the live mouse session).

import { useEffect, useState, type PointerEvent } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { startDrag } from "@crabnebula/tauri-plugin-drag";

type Fixtures = { a: string; b: string; long: string; icon: string };

// > 260 characters once joined under the cache dir, for the Windows check.
const LONG_NAME = Array.from({ length: 6 }, (_, i) => `long-path-segment-${i}-${"x".repeat(36)}`)
  .concat("spike-long.wav")
  .join("/");

export default function DragSpike() {
  const [fixtures, setFixtures] = useState<Fixtures | null>(null);
  const [log, setLog] = useState<string[]>([]);
  const append = (line: string) =>
    setLog((prev) => [`${new Date().toLocaleTimeString()} ${line}`, ...prev].slice(0, 30));

  useEffect(() => {
    Promise.all([
      invoke<string>("spike_fixture_path", { name: "spike-a.wav" }),
      invoke<string>("spike_fixture_path", { name: "spike-b.wav" }),
      invoke<string>("spike_fixture_path", { name: LONG_NAME }),
      invoke<string>("spike_icon_data_uri"),
    ])
      .then(([a, b, long, icon]) => {
        setFixtures({ a, b, long, icon });
        append(`fixtures ready: ${a}`);
      })
      .catch((e) => append(`fixture error: ${String(e)}`));

    const unlisten = listen<{ result: string; x: number; y: number; elapsed_ms: number }>(
      "spike-drag-result",
      (ev) => {
        const p = ev.payload;
        append(`native result: ${p.result} at (${p.x}, ${p.y}) after ${p.elapsed_ms} ms`);
      },
    );
    return () => {
      unlisten.then((f) => f());
    };
  }, []);

  // Rust command path: drag.rs + Windows watchdog.
  const dragViaCommand = (paths: string[]) => (e: PointerEvent<HTMLButtonElement>) => {
    if (e.button !== 0) return;
    append(`pointerdown -> start_spike_drag(${paths.length} file(s))`);
    invoke<string>("start_spike_drag", { paths })
      .then((msg) => append(`command ok: ${msg}`))
      .catch((err) => append(`command error: ${String(err)}`));
  };

  // Plugin JS path: exercises @crabnebula/tauri-plugin-drag end to end.
  const dragViaPlugin = (paths: string[], icon: string) => (e: PointerEvent<HTMLButtonElement>) => {
    if (e.button !== 0) return;
    append(`pointerdown -> plugin startDrag(${paths.length} file(s))`);
    startDrag({ item: paths, icon }, (r) =>
      append(`plugin result: ${r.result} at (${r.cursorPos.x}, ${r.cursorPos.y})`),
    ).catch((err) => append(`plugin error: ${String(err)}`));
  };

  if (!fixtures) {
    return (
      <section>
        <p>Drag spike: preparing fixtures...</p>
      </section>
    );
  }

  return (
    <section>
      <h2>Drag-out spike (U2)</h2>
      <p>Press and hold on a button, then drag into Ableton, Finder, or Explorer.</p>
      <div style={{ display: "flex", flexWrap: "wrap", gap: "0.5rem" }}>
        <button onPointerDown={dragViaCommand([fixtures.a])}>Drag 1 file</button>
        <button onPointerDown={dragViaCommand([fixtures.a, fixtures.b])}>Drag 2 files</button>
        <button onPointerDown={dragViaCommand([fixtures.long])}>Drag long path</button>
        <button onPointerDown={dragViaPlugin([fixtures.a], fixtures.icon)}>
          Drag 1 file (plugin JS API)
        </button>
      </div>
      <pre style={{ fontSize: "0.8rem", whiteSpace: "pre-wrap" }}>{log.join("\n")}</pre>
    </section>
  );
}
