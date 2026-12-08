// Node art for the map: one small SVG per node (gradient card, icon, agent
// badges), drawn by cytoscape as the node's background image.

export type ArtKind = "dir" | "group" | "file";

const ICONS: Record<ArtKind, string> = {
  // folder
  dir: "M3 7.5A1.5 1.5 0 0 1 4.5 6H9l2 2h8.5A1.5 1.5 0 0 1 21 9.5v8a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 17.5z",
  // stacked layers
  group: "M12 4 3 8.5l9 4.5 9-4.5z M3 12.5l9 4.5 9-4.5 M3 16.5l9 4.5 9-4.5",
  // code file
  file: "M7 3h7l5 5v12a1 1 0 0 1-1 1H7a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1z M14 3v5h5 M10.5 12.5l-2 2 2 2 M13.5 12.5l2 2-2 2",
};

const cache = new Map<string, string>();

/** `color` is a CSS color cytoscape also understands (comma hsl). */
export function cardArt(kind: ArtKind, color: string, w: number, h: number, logos: readonly string[] = []): string {
  const W = Math.max(8, Math.round(w));
  const H = Math.max(8, Math.round(h));
  const key = `${kind}|${color}|${W}|${H}|${logos.map((l) => l.length + l.slice(-16)).join(",")}`;
  const hit = cache.get(key);
  if (hit) return hit;

  const parts: string[] = [];
  parts.push(
    `<defs>` +
      `<linearGradient id="g" x1="0" y1="0" x2="0.35" y2="1"><stop offset="0" stop-color="${color}" stop-opacity="0.38"/><stop offset="1" stop-color="${color}" stop-opacity="0.06"/></linearGradient>` +
      `<radialGradient id="s" cx="0.15" cy="-0.1" r="1"><stop offset="0" stop-color="#ffffff" stop-opacity="0.14"/><stop offset="0.6" stop-color="#ffffff" stop-opacity="0"/></radialGradient>` +
      `</defs>`,
    `<rect width="${W}" height="${H}" fill="url(#g)"/>`,
    `<rect width="${W}" height="${H}" fill="url(#s)"/>`,
  );
  if (kind === "file") {
    const s = Math.min(W, H) * 0.52;
    parts.push(
      `<g transform="translate(${(W - s) / 2} ${(H - s) / 2}) scale(${s / 24})" fill="none" stroke="${color}" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="${ICONS.file}"/></g>`,
    );
  } else {
    // An accent along the top and the icon in the corner.
    parts.push(`<rect width="${W}" height="3" fill="${color}" opacity="0.9"/>`);
    const s = Math.min(14, H * 0.34);
    parts.push(
      `<g transform="translate(8 8) scale(${s / 24})" fill="none" stroke="${color}" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" opacity="0.95"><path d="${ICONS[kind]}"/></g>`,
    );
  }
  // Agent badges, top right.
  const b = kind === "file" ? Math.min(15, W * 0.48) : Math.min(18, H * 0.42);
  logos.forEach((src, i) => {
    const x = W - (i + 1) * (b + 3) - (kind === "file" ? 0 : 4);
    const y = kind === "file" ? 0 : 5;
    parts.push(
      `<circle cx="${x + b / 2}" cy="${y + b / 2}" r="${b / 2 + 1}" fill="#0b0b10" fill-opacity="0.9" stroke="#ffffff" stroke-opacity="0.18"/>`,
      `<image href="${src}" x="${x + b * 0.14}" y="${y + b * 0.14}" width="${b * 0.72}" height="${b * 0.72}"/>`,
    );
  });
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${W}" height="${H}" viewBox="0 0 ${W} ${H}">${parts.join("")}</svg>`;
  const url = `data:image/svg+xml;utf8,${encodeURIComponent(svg)}`;
  if (cache.size > 4000) cache.clear();
  cache.set(key, url);
  return url;
}
