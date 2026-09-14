import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import DragSpike from "./DragSpike";

function App() {
  const [engineVersion, setEngineVersion] = useState<string | null>(null);

  useEffect(() => {
    invoke<string>("engine_version")
      .then(setEngineVersion)
      .catch(() => setEngineVersion("unavailable"));
  }, []);

  return (
    <main className="container">
      <h1>Sample Organizer</h1>
      <p>Engine version: {engineVersion ?? "loading..."}</p>
      {/* U2 throwaway drag-out spike; removed once U11 lands the real drag surface. */}
      <DragSpike />
    </main>
  );
}

export default App;
