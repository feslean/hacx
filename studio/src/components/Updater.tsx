// Studio updates itself from GitHub releases (Tauri's updater plugin).
//
// The main window checks on start and every few hours. A new version shows a
// small notice; "Update and restart" downloads it (signed: the updater
// refuses anything not signed with hacx's release key), installs it and
// restarts Studio. Offline, or where GitHub is blocked, nothing shows.

import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { Update } from "@tauri-apps/plugin-updater";
import { inTauri } from "../connect";

const EVERY = 6 * 3600_000;

type State =
  | { k: "none" }
  | { k: "ready"; u: Update }
  | { k: "getting"; u: Update; pct: number | null }
  | { k: "installing"; u: Update }
  | { k: "failed"; u: Update; error: string };

export default function Updater() {
  const [s, setS] = useState<State>({ k: "none" });
  const [later, setLater] = useState(false);

  useEffect(() => {
    if (!inTauri() || import.meta.env.DEV) return;
    let stop = false;
    const look = async () => {
      try {
        const { check } = await import("@tauri-apps/plugin-updater");
        const u = await check();
        if (u && !stop) setS((cur) => (cur.k === "none" || cur.k === "ready" ? { k: "ready", u } : cur));
      } catch {
        // offline, or GitHub unreachable: look again later
      }
    };
    void look();
    const t = window.setInterval(look, EVERY);
    return () => {
      stop = true;
      window.clearInterval(t);
    };
  }, []);

  if (s.k === "none" || (later && s.k === "ready")) return null;
  const u = s.u;

  const install = async () => {
    let got = 0;
    let total = 0;
    setS({ k: "getting", u, pct: null });
    try {
      await u.download((e) => {
        if (e.event === "Started") total = e.data.contentLength ?? 0;
        else if (e.event === "Progress") {
          got += e.data.chunkLength;
          setS({ k: "getting", u, pct: total ? Math.min(100, Math.round((got / total) * 100)) : null });
        }
      });
      setS({ k: "installing", u });
      await invoke("update_prepare");
      try {
        await u.install(); // on Windows the installer takes over and reopens Studio
      } catch (e) {
        await invoke("update_undo");
        throw e;
      }
      const { relaunch } = await import("@tauri-apps/plugin-process");
      await relaunch();
    } catch (e) {
      setS({ k: "failed", u, error: e instanceof Error ? e.message : String(e) });
    }
  };

  return (
    <div className="updater" role="status" title={u.body ? `What's new in ${u.version}:\n\n${u.body}` : undefined}>
      {s.k === "ready" && (
        <>
          <span>
            <b>hacx Studio {u.version}</b> is available <span className="muted">(you have {u.currentVersion})</span>
          </span>
          <button className="primary" onClick={install}>Update and restart</button>
          <button onClick={() => setLater(true)}>Later</button>
        </>
      )}
      {s.k === "getting" && <span>Downloading {u.version}… {s.pct !== null ? `${s.pct}%` : ""}</span>}
      {s.k === "installing" && <span>Installing {u.version}… Studio restarts by itself.</span>}
      {s.k === "failed" && (
        <>
          <span>
            Couldn't update to {u.version}: {s.error}
            <br />
            <span className="muted">You can download it from github.com/feslean/hacx/releases.</span>
          </span>
          <button className="primary" onClick={install}>Try again</button>
          <button onClick={() => setS({ k: "ready", u })}>Close</button>
        </>
      )}
    </div>
  );
}
