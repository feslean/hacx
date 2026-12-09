// Line diff (Myers O(ND)) for gutter change marks.

/** A replaced region: lines [aStart, aEnd) of the old text became [bStart, bEnd) of the new (0-based). */
export interface Hunk {
  aStart: number;
  aEnd: number;
  bStart: number;
  bEnd: number;
}

/** Past this many edits the middle is reported as one replaced block. */
const MAX_D = 1200;

export function diffLines(a: string[], b: string[]): Hunk[] {
  // Trim the common head and tail: most live edits touch a few lines.
  let head = 0;
  while (head < a.length && head < b.length && a[head] === b[head]) head++;
  let ta = a.length;
  let tb = b.length;
  while (ta > head && tb > head && a[ta - 1] === b[tb - 1]) {
    ta--;
    tb--;
  }
  if (head === ta && head === tb) return [];
  if (head === ta || head === tb) return [{ aStart: head, aEnd: ta, bStart: head, bEnd: tb }];

  const A = a.slice(head, ta);
  const B = b.slice(head, tb);
  const n = A.length;
  const m = B.length;
  const max = Math.min(n + m, MAX_D);
  const off = max + 1;
  const v = new Int32Array(2 * max + 3);
  const trace: Int32Array[] = [];
  let found = false;
  outer: for (let d = 0; d <= max; d++) {
    trace.push(v.slice());
    for (let k = -d; k <= d; k += 2) {
      let x = k === -d || (k !== d && v[off + k - 1] < v[off + k + 1]) ? v[off + k + 1] : v[off + k - 1] + 1;
      let y = x - k;
      while (x < n && y < m && A[x] === B[y]) {
        x++;
        y++;
      }
      v[off + k] = x;
      if (x >= n && y >= m) {
        found = true;
        break outer;
      }
    }
  }
  if (!found) return [{ aStart: head, aEnd: ta, bStart: head, bEnd: tb }];

  // Walk back through the trace, collecting matched (snake) line pairs.
  const pairs: [number, number][] = [];
  let x = n;
  let y = m;
  for (let d = trace.length - 1; d > 0; d--) {
    const vv = trace[d];
    const k = x - y;
    const prevK = k === -d || (k !== d && vv[off + k - 1] < vv[off + k + 1]) ? k + 1 : k - 1;
    const px = vv[off + prevK];
    const py = px - prevK;
    while (x > px && y > py) {
      x--;
      y--;
      pairs.push([x, y]);
    }
    x = px;
    y = py;
  }
  while (x > 0 && y > 0) {
    x--;
    y--;
    pairs.push([x, y]);
  }
  pairs.reverse();

  // Gaps between matched pairs are the hunks.
  const out: Hunk[] = [];
  let ia = 0;
  let ib = 0;
  for (const [pa, pb] of [...pairs, [n, m] as [number, number]]) {
    if (pa > ia || pb > ib) out.push({ aStart: head + ia, aEnd: head + pa, bStart: head + ib, bEnd: head + pb });
    ia = pa + 1;
    ib = pb + 1;
  }
  return out;
}

/** Where old line `line` (1-based) sits in the new text, or null if it was replaced. */
export function mapLine(hunks: Hunk[], line: number): number | null {
  const i = line - 1;
  let shift = 0;
  for (const h of hunks) {
    if (i < h.aStart) break;
    if (i < h.aEnd) return null;
    shift += h.bEnd - h.bStart - (h.aEnd - h.aStart);
  }
  return line + shift;
}
