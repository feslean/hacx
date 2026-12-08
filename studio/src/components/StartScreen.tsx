import { useEffect, useState } from "react";
import { inTauri, openRepo, pickFolder, recentRepos, type Session } from "../connect";

export default function StartScreen({ onOpen }: { onOpen: (s: Session) => void }) {
  const [recent, setRecent] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const tauri = inTauri();

  useEffect(() => {
    if (tauri) recentRepos().then(setRecent).catch(() => {});
  }, [tauri]);

  const open = async (path: string | null) => {
    if (!path) return;
    setBusy(true);
    setError(null);
    try {
      onOpen(await openRepo(path));
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="start">
      <div className="start-card">
        <h1>
          <img src="/hacx.svg" alt="" /> hacx Studio
        </h1>
        {tauri ? (
          <>
            <p>Open a hacx repository. A git repository is imported on first open.</p>
            <button className="btn primary" disabled={busy} onClick={async () => open(await pickFolder())}>
              {busy ? "Opening…" : "Open folder…"}
            </button>
            {recent.length > 0 && (
              <div className="recent">
                <div className="head" style={{ padding: "6px 0" }}>Recent</div>
                {recent.map((r) => (
                  <button key={r} disabled={busy} onClick={() => open(r)}>{r}</button>
                ))}
              </div>
            )}
          </>
        ) : (
          <p>
            Running in a browser: start <span className="mono">hxd</span> in a repository, then open this page with
            <span className="mono"> ?port=…&amp;token=…</span> from <span className="mono">.hacx/daemon.json</span>.
          </p>
        )}
        {error && <div className="error">{error}</div>}
      </div>
    </div>
  );
}
