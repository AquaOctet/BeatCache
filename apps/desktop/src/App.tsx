import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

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
    </main>
  );
}

export default App;
