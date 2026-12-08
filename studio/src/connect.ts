// How Studio finds its daemon.
//
// In the Tauri app the Rust side starts (or reuses) `hxd` for the chosen
// repository and returns its port and token. In a plain browser (Vite dev),
// pass them in the URL: http://127.0.0.1:1420/?port=1234&token=abc

import { invoke, isTauri } from "@tauri-apps/api/core";

export interface Session {
  port: number;
  token: string;
  root: string;
}

export const inTauri = (): boolean => {
  try {
    return isTauri();
  } catch {
    return false;
  }
};

export function sessionFromUrl(): Session | null {
  const q = new URLSearchParams(window.location.search);
  const port = Number(q.get("port"));
  const token = q.get("token");
  return port && token ? { port, token, root: q.get("root") ?? "" } : null;
}

export async function openRepo(path: string): Promise<Session> {
  return invoke<Session>("open_repo", { path });
}

export async function recentRepos(): Promise<string[]> {
  return invoke<string[]>("recent_repos");
}

export async function pickFolder(): Promise<string | null> {
  const { open } = await import("@tauri-apps/plugin-dialog");
  const r = await open({ directory: true, multiple: false, title: "Open a hacx or git repository" });
  return typeof r === "string" ? r : null;
}
