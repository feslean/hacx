// Agent brand logos (transparent PNGs in public/agents, from the LobeHub AI
// icon set, @lobehub/icons-static-png 2.13.0, dark variants).
import { useEffect, useState } from "react";

interface Brand {
  key: string;
  name: string;
  file: string;
  test: RegExp;
}

const BRANDS: Brand[] = [
  { key: "claude", name: "Claude", file: "claude-color", test: /claude|anthropic|\bopus\b|\bsonnet\b|\bhaiku\b|\bfable\b/i },
  { key: "openai", name: "OpenAI", file: "openai", test: /openai|chatgpt|\bgpt|codex|\bo[1345](-mini|-pro)?\b/i },
  { key: "gemini", name: "Gemini", file: "gemini-color", test: /gemini|bard|google|jules/i },
  { key: "deepseek", name: "DeepSeek", file: "deepseek-color", test: /deepseek/i },
  { key: "grok", name: "Grok", file: "grok", test: /grok|\bxai\b|x\.ai/i },
  { key: "mistral", name: "Mistral", file: "mistral-color", test: /mistral|codestral|devstral|magistral/i },
  { key: "meta", name: "Meta Llama", file: "meta-color", test: /llama|\bmeta\b/i },
  { key: "qwen", name: "Qwen", file: "qwen-color", test: /qwen|alibaba|tongyi/i },
  { key: "copilot", name: "GitHub Copilot", file: "githubcopilot", test: /copilot/i },
  { key: "cursor", name: "Cursor", file: "cursor", test: /cursor/i },
  { key: "kimi", name: "Kimi", file: "kimi-color", test: /kimi|moonshot/i },
  { key: "zhipu", name: "GLM", file: "zhipu-color", test: /\bglm\b|zhipu|chatglm/i },
  { key: "minimax", name: "MiniMax", file: "minimax-color", test: /minimax/i },
  { key: "cohere", name: "Cohere", file: "cohere-color", test: /cohere|command-r/i },
  { key: "perplexity", name: "Perplexity", file: "perplexity-color", test: /perplexity|sonar/i },
  { key: "windsurf", name: "Windsurf", file: "windsurf", test: /windsurf|codeium|cascade/i },
];

export function brandOf(agent: string): Brand | null {
  return BRANDS.find((b) => b.test.test(agent)) ?? null;
}

/** A key that groups an agent with others of its brand ("?name" when unknown). */
export const brandKey = (agent: string) => brandOf(agent)?.key ?? `?${agent}`;

export const logoUrl = (b: Brand) => `${import.meta.env.BASE_URL}agents/${b.file}.png`;

// Logos as data URLs, so they can sit inside the map's SVG node art.
const dataUrls = new Map<string, string>();
let loading: Promise<void> | null = null;
function loadAll(): Promise<void> {
  loading ??= Promise.all(
    BRANDS.map(async (b) => {
      try {
        const blob = await (await fetch(logoUrl(b))).blob();
        const url = await new Promise<string>((ok, bad) => {
          const r = new FileReader();
          r.onload = () => ok(r.result as string);
          r.onerror = bad;
          r.readAsDataURL(blob);
        });
        dataUrls.set(b.key, url);
      } catch {
        /* the logo just won't show */
      }
    }),
  ).then(() => undefined);
  return loading;
}

/** The logo of `agent` as a data URL, once loaded. */
export const logoData = (agent: string) => {
  const b = brandOf(agent);
  return b ? dataUrls.get(b.key) : undefined;
};

/** True once the logos are loaded (re-renders the caller then). */
export function useLogos(): boolean {
  const [ready, setReady] = useState(dataUrls.size > 0);
  useEffect(() => {
    let live = true;
    loadAll().then(() => live && setReady(true));
    return () => {
      live = false;
    };
  }, []);
  return ready;
}
