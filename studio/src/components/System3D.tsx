import ContextMenu, { relationItems, symbolItems, type Menu } from "./ContextMenu";
import type { Nav } from "../App";
import { useContext, useCallback, useEffect, useMemo, useRef, useState } from "react";
import * as THREE from "three";
import { OrbitControls } from "three/examples/jsm/controls/OrbitControls.js";
import { CSS2DObject, CSS2DRenderer } from "three/examples/jsm/renderers/CSS2DRenderer.js";
import { dirColor, type Graph } from "../api";
import type { Side } from "../mapModel";
import { agentColor, type Impact } from "../lineage";
import { OrgContext } from "../org";
import { useCoord } from "../coord";
import { logoData, useLogos } from "../agentLogos";
import { buildSystem, SUN, WHOLE, type Body, type Moon, type SysLink } from "../systemModel";
import { num, on, settings, slice, str, useSettings } from "../settings";

interface Props {
  graph: Graph;
  sun: Side;
  onClose: () => void;
  onOpen: (path: string) => void;
  /** Open with a symbol, a lock or a second file beside it. */
  onNav?: (n: Nav) => void;
  /** Make another part of the code the sun. */
  onFocus: (side: Side) => void;
  /** The commit lineage is showing, if any: what it changed and what that reaches. */
  impact?: Impact | null;
  /** Logos of the agents behind that commit. */
  logos?: string[];
  lineage?: boolean;
  onLineage?: () => void;
  /** Files edited in the last seconds: path -> when (ms). */
  liveEdits?: Map<string, number>;
}

/** How long a live edit glows. */
const LIVE_MS = 8000;
/** An agent counts as working on its lease while it ran hx this recently (s). */
const WORKING_S = 180;
/** How long edits stay in the live feed. */
const FEED_MS = 5 * 60 * 1000;

/** An agent's logo, or a colored initial when its brand is unknown. */
function agentBadge(agent: string): HTMLElement {
  const src = logoData(agent);
  if (src) {
    const img = document.createElement("img");
    img.src = src;
    img.alt = agent;
    return img;
  }
  const s = document.createElement("i");
  s.textContent = (agent.trim()[0] ?? "?").toUpperCase();
  s.style.background = agentColor(agent);
  return s;
}

/** `hsl(190 85% 62%)` (CSS4) to a THREE color. */
function color3(folder: string): THREE.Color {
  const css = dirColor(folder).replace(/^hsl\((\S+) (\S+) (\S+)\)$/, "hsl($1, $2, $3)");
  return new THREE.Color(css);
}

/** Even points on a sphere. */
function fibonacci(n: number, r: number): THREE.Vector3[] {
  const out: THREE.Vector3[] = [];
  const g = Math.PI * (3 - Math.sqrt(5));
  for (let i = 0; i < n; i++) {
    const y = n === 1 ? 0 : 1 - (i / (n - 1)) * 2;
    const rr = Math.sqrt(1 - y * y);
    out.push(new THREE.Vector3(Math.cos(g * i) * rr * r, y * r, Math.sin(g * i) * rr * r));
  }
  return out;
}

/** A moon's (or a cut moon's body's) short name. */
function moonName(id: string): string {
  const [path, sym] = id.split("::");
  return sym ? sym : (path.split("/").pop() ?? path);
}

/** Glass shell: clear in the middle, lit at the rim, faint latitude lines and a slow sweep. */
const GLASS_VERT = `
varying vec3 vN; varying vec3 vV; varying vec3 vP;
void main() {
  vec4 wp = modelMatrix * vec4(position, 1.0);
  vN = normalize(mat3(modelMatrix) * normal);
  vV = normalize(cameraPosition - wp.xyz);
  vP = position;
  gl_Position = projectionMatrix * viewMatrix * wp;
}`;
const GLASS_FRAG = `
uniform vec3 uColor; uniform float uGlow; uniform float uTime;
uniform float uFill; uniform float uRimPow; uniform float uRim; uniform float uTint; uniform float uSpec;
uniform float uLatOn; uniform float uLatN; uniform float uSweepOn; uniform float uSweepSpeed; uniform float uAlpha;
uniform vec3 uFlash; uniform float uFlashAmt; uniform float uDim;
varying vec3 vN; varying vec3 vV; varying vec3 vP;
void main() {
  vec3 n = normalize(vN); vec3 v = normalize(vV);
  float rim = pow(1.0 - max(dot(n, v), 0.0), uRimPow);
  float lat = uLatOn * smoothstep(0.93, 1.0, abs(sin(vP.y * uLatN))) * 0.09;
  float sweep = uSweepOn * smoothstep(0.985, 1.0, sin(vP.y * 3.0 - uTime * uSweepSpeed)) * 0.16;
  vec3 L = normalize(vec3(-0.45, 0.8, 0.4));
  float spec = pow(max(dot(reflect(-L, n), v), 0.0), 40.0) * uSpec;
  vec3 col = uColor * (uTint + rim * 1.8 * uGlow) + vec3(spec + rim * 0.16);
  col = mix(col, uFlash * 1.4, clamp(uFlashAmt * (0.25 + rim * 1.2), 0.0, 1.0));
  float a = clamp((uFill + rim * uRim * uGlow + (lat + sweep) * (1.0 - rim) + spec + uFlashAmt * rim * 0.9) * uAlpha * uDim, 0.0, 1.0);
  gl_FragColor = vec4(col, a);
}`;

interface Hover {
  x: number;
  y: number;
  title: string;
  lines: string[];
}

/**
 * The planetary view: the sun is the code in focus, a glass sphere with its
 * APIs inside as moons; the code it talks to orbits as planets; relations run
 * moon to moon, with pulses travelling in the direction of use.
 */
export default function System3D({ graph, sun, onClose, onOpen, onNav, onFocus, impact = null, logos = [], lineage = false, onLineage, liveEdits }: Props) {
  const nav = onNav ?? ((n: Nav) => onOpen(n.path));
  const [menu, setMenu] = useState<Menu | null>(null);
  const closeMenu = useCallback(() => setMenu(null), []);
  // A link end is a moon (`path::symbol`) or, when the moon was cut, a whole body.
  const endOf = (id: string) => {
    const i = id.indexOf("::");
    return i < 0 ? { path: id, symbol: null } : { path: id.slice(0, i), symbol: id.slice(i + 2) || null };
  };
  const linkMenu = (l: SysLink, x: number, y: number) => {
    const a = endOf(l.from);
    const b = endOf(l.to);
    const isFile = (p: string) => graph.files.some((f) => f.path === p);
    if (!isFile(a.path) || !isFile(b.path)) return setMenu({ x, y, title: `${l.fromBody} → ${l.toBody}`, items: [{ label: "Show this relation", run: () => setPickedLink(l) }] });
    setMenu({ x, y, title: `${a.symbol ?? a.path} → ${b.symbol ?? b.path}`, items: [...relationItems(graph, { kind: l.kind, from: a.path, to: b.path, fromSymbol: a.symbol, toSymbol: b.symbol }, nav), { label: "Show this relation", run: () => setPickedLink(l) }] });
  };
  const moonMenu = (m: Moon, x: number, y: number) => setMenu({ x, y, title: m.symbol ?? m.path, items: symbolItems(m.path, m.symbol, nav) });
  // Live work: which files are being edited right now, and by whom.
  const { local } = useContext(OrgContext);
  const logosReady = useLogos();
  // Agents at work: a lease held by an agent that ran hx in the last few minutes.
  const coord = useCoord();
  const nowS = Math.floor(Date.now() / 1000);
  const working = coord.leases
    .map((l) => ({ l, seen: Math.max(0, ...(coord.presence ?? []).filter((p) => p.agent === l.holder).map((p) => p.seen)) }))
    .filter(({ seen }) => nowS - seen <= WORKING_S)
    .map(({ l, seen }) => ({ target: l.target, agent: l.holder, note: l.note ?? "", seen }));
  const liveRef = useRef<{ edits: Map<string, number>; who: Map<string, string>; working: typeof working }>({ edits: new Map(), who: new Map(), working: [] });
  const liveSeq = useRef(0);
  {
    const who = new Map([...local].filter(([p]) => liveEdits?.has(p)).map(([p, e]) => [p, e.agent]));
    const sig =
      [...(liveEdits ?? new Map())].map(([p, at]) => `${p}@${at}`).join() + [...who].join() + String(logosReady) + working.map((w) => `${w.agent}>${w.target}`).join();
    if ((liveRef.current as { sig?: string }).sig !== sig) {
      liveRef.current = Object.assign({ edits: new Map(liveEdits ?? []), who, working }, { sig });
      liveSeq.current++;
    }
  }
  const lastLive = useRef(-1);
  // The file an agent touched last (inside `within` when given): where "go to what they're editing" lands.
  const inside = (within: string, path: string) => {
    const w = within.split("::")[0].replace(/\/+$/, "");
    return !w || path === w || path.startsWith(w + "/");
  };
  const lastFileOf = (agent: string, within: string | ((path: string) => boolean) = "") => {
    let best: [string, number] | null = null;
    const ok = typeof within === "string" ? (p: string) => inside(within, p) : within;
    for (const [p, e] of local) if (e.agent === agent && ok(p) && (!best || e.at > best[1])) best = [p, e.at];
    return best?.[0] ?? null;
  };
  const lastFileRef = useRef(lastFileOf);
  lastFileRef.current = lastFileOf;
  const feed = [...local]
    .filter(([, e]) => Date.now() - e.at < FEED_MS)
    .sort((a, b) => b[1].at - a[1].at)
    .slice(0, 8);
  const [, setTick] = useState(0);
  const feeding = feed.length > 0 || working.length > 0;
  useEffect(() => {
    if (!feeding) return;
    const t = window.setInterval(() => setTick((x) => x + 1), 1000);
    return () => window.clearInterval(t);
  }, [feeding]);
  const impactRef = useRef<Impact | null>(null);
  const logosRef = useRef<string[]>([]);
  const impactSeq = useRef(0);
  const lastSeq = useRef(-1);
  if (impactRef.current !== impact || logosRef.current.join() !== logos.join()) {
    impactRef.current = impact;
    logosRef.current = logos;
    impactSeq.current++;
  }
  const box = useRef<HTMLDivElement>(null);
  const S = useSettings();
  const settingsRef = useRef(S);
  settingsRef.current = S;
  const sysKey = slice(S, "sys.");
  const lim = { planets: num(S, "sys.maxPlanets"), sunMoons: num(S, "sys.maxSunMoons"), planetMoons: num(S, "sys.maxPlanetMoons") };
  const sys = useMemo(
    () => buildSystem(graph, sun, lim),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [graph, sun, lim.planets, lim.sunMoons, lim.planetMoons],
  );
  /** The camera, kept when the scene is rebuilt for a settings change. */
  const camRef = useRef<{ key: string; pos: THREE.Vector3; target: THREE.Vector3 } | null>(null);
  const [hover, setHover] = useState<Hover | null>(null);
  const [picked, setPicked] = useState<Body | null>(null);
  const [pickedLink, setPickedLink] = useState<SysLink | null>(null);
  const [still, setStill] = useState(() => localStorage.getItem("hacx.sys.still") === "1" || !on(settings.get(), "sys.rotate"));
  const stillRef = useRef(still);
  stillRef.current = still;
  const resetRef = useRef<() => void>(() => {});
  const handlers = useRef({ onOpen, onFocus, setPicked, setPickedLink, linkMenu, moonMenu });
  handlers.current = { onOpen, onFocus, setPicked, setPickedLink, linkMenu, moonMenu };

  useEffect(() => {
    const host = box.current;
    if (!host) return;
    const W = () => host.clientWidth || 800;
    const H = () => host.clientHeight || 600;
    const C = settingsRef.current;
    const IMPORT = new THREE.Color(str(C, "sys.importColor"));
    const CALL = new THREE.Color(str(C, "sys.callColor"));
    const single = str(C, "sys.color") === "single" ? new THREE.Color(str(C, "sys.single")) : null;
    const colorOf = (folder: string) => (single ? single.clone() : color3(folder));

    const renderer = new THREE.WebGLRenderer({ antialias: true, alpha: true });
    renderer.toneMapping = on(C, "sys.tone") ? THREE.ACESFilmicToneMapping : THREE.NoToneMapping;
    renderer.setPixelRatio(Math.min(2, window.devicePixelRatio));
    renderer.setSize(W(), H());
    host.appendChild(renderer.domElement);
    const labels = new CSS2DRenderer();
    labels.setSize(W(), H());
    labels.domElement.className = "sys-labels";
    host.appendChild(labels.domElement);

    const scene = new THREE.Scene();
    scene.fog = new THREE.FogExp2(0x07070b, num(C, "sys.fog"));
    const camera = new THREE.PerspectiveCamera(num(C, "sys.fov"), W() / H(), 0.1, 6000);
    const controls = new OrbitControls(camera, renderer.domElement);
    controls.enableDamping = on(C, "sys.damping");
    controls.dampingFactor = 0.08;
    controls.zoomSpeed = num(C, "sys.zoomSpeed");
    controls.autoRotate = on(C, "sys.autoRotate");
    controls.autoRotateSpeed = 0.6;
    controls.zoomToCursor = true;

    scene.add(new THREE.AmbientLight(0xffffff, 0.55));
    const key = new THREE.DirectionalLight(0xffffff, 1.1);
    key.position.set(60, 120, 80);
    scene.add(key);
    scene.add(new THREE.PointLight(0xffffff, 2.2, 0, 0));

    // A faint starfield for depth.
    if (on(C, "sys.stars")) {
      const n = num(C, "sys.starCount");
      const pos = new Float32Array(n * 3);
      for (let i = 0; i < n; i++) {
        const v = new THREE.Vector3().randomDirection().multiplyScalar(700 + Math.random() * 900);
        pos.set([v.x, v.y, v.z], i * 3);
      }
      const g = new THREE.BufferGeometry();
      g.setAttribute("position", new THREE.BufferAttribute(pos, 3));
      scene.add(new THREE.Points(g, new THREE.PointsMaterial({ color: str(C, "sys.starColor"), size: 1.4, sizeAttenuation: false, fog: false, transparent: true, opacity: num(C, "sys.starAlpha") })));
    }

    const uTime = { value: 0 };
    const shells = new Map<string, THREE.ShaderMaterial>(); // body id -> shell
    const shell = (id: string, c: THREE.Color) => {
      const m = new THREE.ShaderMaterial({
        uniforms: {
          uColor: { value: c },
          uGlow: { value: 1 },
          uTime,
          uFill: { value: num(C, "sys.fill") },
          uRimPow: { value: num(C, "sys.rimPower") },
          uRim: { value: num(C, "sys.rim") },
          uTint: { value: num(C, "sys.tint") },
          uSpec: { value: num(C, "sys.spec") },
          uLatOn: { value: on(C, "sys.lat") ? 1 : 0 },
          uLatN: { value: num(C, "sys.latN") },
          uSweepOn: { value: on(C, "sys.sweep") ? 1 : 0 },
          uSweepSpeed: { value: num(C, "sys.sweepSpeed") },
          uAlpha: { value: num(C, "sys.alpha") },
          uFlash: { value: new THREE.Color(0xffffff) },
          uFlashAmt: { value: 0 },
          uDim: { value: 1 },
        },
        vertexShader: GLASS_VERT,
        fragmentShader: GLASS_FRAG,
        transparent: true,
        depthWrite: false,
      });
      shells.set(id, m);
      return m;
    };
    const glowTex = (() => {
      const cv = document.createElement("canvas");
      cv.width = cv.height = 128;
      const g = cv.getContext("2d")!;
      const gr = g.createRadialGradient(64, 64, 0, 64, 64, 64);
      gr.addColorStop(0, "rgba(255,255,255,1)");
      gr.addColorStop(0.22, "rgba(255,255,255,0.42)");
      gr.addColorStop(0.55, "rgba(255,255,255,0.08)");
      gr.addColorStop(1, "rgba(255,255,255,0)");
      g.fillStyle = gr;
      g.fillRect(0, 0, 128, 128);
      return new THREE.CanvasTexture(cv);
    })();
    const glow = (c: THREE.Color, size: number, opacity: number) => {
      const s = new THREE.Sprite(new THREE.SpriteMaterial({ map: glowTex, color: c, transparent: true, opacity: Math.min(1, opacity * num(C, "sys.glow")), blending: THREE.AdditiveBlending, depthWrite: false }));
      s.scale.setScalar(size);
      return s;
    };
    /** A thin tilted ring around a body. */
    const halo = (c: THREE.Color, r: number, tilt: number, opacity: number): THREE.Object3D => {
      if (!on(C, "sys.rings")) return new THREE.Group();
      opacity = Math.min(1, opacity * num(C, "sys.ringOpacity"));
      const m = new THREE.Mesh(
        new THREE.RingGeometry(r * 1.3, r * 1.335, 128),
        new THREE.MeshBasicMaterial({ color: c, transparent: true, opacity, side: THREE.DoubleSide, blending: THREE.AdditiveBlending, depthWrite: false }),
      );
      m.rotation.set(Math.PI / 2 + tilt, 0, tilt * 0.6);
      return m;
    };
    const detail = num(C, "sys.detail");
    const sphere = new THREE.SphereGeometry(1, detail, Math.max(6, Math.round(detail * 0.66)));
    const small = new THREE.SphereGeometry(1, 16, 12);

    // Everything clickable, by kind.
    const moonMeshes: THREE.Mesh[] = [];
    const moonLook = new Map<THREE.Mesh, { color: THREE.Color; opacity: number; size: number; path: string }>();
    const bodyLabel = new Map<string, HTMLElement>(); // body id -> label element
    const bodyPaths = new Map<string, Set<string>>([[SUN, new Set(sys.sun.paths)], ...sys.planets.map((p): [string, Set<string>] => [p.id, new Set(p.paths)])]);
    const bodyMeshes: THREE.Mesh[] = [];
    const anchor = new Map<string, THREE.Object3D>(); // moon or body id -> object
    const info = new Map<THREE.Object3D, { body?: Body; moon?: Moon }>();

    const label = (text: string, sub: string, cls: string) => {
      const d = document.createElement("div");
      d.className = `sys-label ${cls}`;
      if (!on(C, "sys.labels")) d.style.display = "none";
      d.innerHTML = `<b></b><span></span>`;
      (d.firstChild as HTMLElement).textContent = text;
      (d.lastChild as HTMLElement).textContent = sub;
      return new CSS2DObject(d);
    };

    const placeMoons = (parent: THREE.Object3D, moons: Moon[], r: number, c: THREE.Color, scale: number) => {
      const maxW = Math.max(1, ...moons.map((m) => m.weight));
      fibonacci(moons.length, r).forEach((p, i) => {
        const m = moons[i];
        const size = num(C, "sys.moonSize") * scale * (0.45 + 0.75 * Math.sqrt(m.weight / maxW));
        const api = m.role === "api";
        const mat = new THREE.MeshBasicMaterial({
          color: api ? c.clone().lerp(new THREE.Color(str(C, "sys.moonApiMix")), num(C, "sys.moonApiAmt")) : c.clone().multiplyScalar(0.5),
          transparent: true,
          opacity: num(C, "sys.moonAlpha") * (api ? 1 : num(C, "sys.moonCallerOpacity")),
        });
        const mesh = new THREE.Mesh(small, mat);
        mesh.scale.setScalar(size);
        mesh.position.copy(p);
        parent.add(mesh);
        if (api && on(C, "sys.moonGlow")) {
          const g = glow(c, size * 4.2, num(C, "sys.moonGlowStr") * num(C, "sys.moonAlpha"));
          g.position.copy(p);
          parent.add(g);
        }
        moonMeshes.push(mesh);
        moonLook.set(mesh, { color: mat.color.clone(), opacity: mat.opacity, size, path: m.path });
        anchor.set(m.id, mesh);
        info.set(mesh, { moon: m });
      });
    };

    // The sun.
    const sunColor = colorOf(sys.sun.folder);
    const spread = num(C, "sys.moonSpread");
    const R = num(C, "sys.sunSize") * Math.min(24, 10 + Math.sqrt(sys.sun.moons.length) * 1.1);
    const sunGroup = new THREE.Group();
    scene.add(sunGroup);
    const sunMesh = new THREE.Mesh(sphere, shell(SUN, sunColor));
    sunMesh.scale.setScalar(R);
    sunGroup.add(sunMesh);
    sunGroup.add(glow(sunColor, R * 3.6, 0.2));
    sunGroup.add(glow(sunColor, R * 1.25, 0.35));
    sunGroup.add(halo(sunColor, R, 0.28, 0.35));
    sunGroup.add(halo(sunColor, R * 1.12, -0.5, 0.14));
    const core = new THREE.Mesh(small, new THREE.MeshBasicMaterial({ color: sunColor.clone().lerp(new THREE.Color(0xffffff), 0.6) }));
    core.scale.setScalar(R * 0.06);
    sunGroup.add(core);
    sunGroup.add(glow(sunColor.clone().lerp(new THREE.Color(0xffffff), 0.5), R * 0.5, 0.9));
    const sunInner = new THREE.Group();
    sunGroup.add(sunInner);
    placeMoons(sunInner, sys.sun.moons, R * spread, sunColor, Math.max(0.55, R * 0.045));
    bodyMeshes.push(sunMesh);
    anchor.set(SUN, core);
    info.set(sunMesh, { body: sys.sun });
    const whole = sun.id === WHOLE;
    const sunLabel = label(
      sys.sun.label,
      whole ? `repository root · ${sys.sun.paths.length} root files linked` : `${sys.sun.paths.length} files · ${sys.sun.moons.filter((m) => m.role === "api").length} APIs used outside`,
      "sun",
    );
    sunLabel.position.set(0, R + 3, 0);
    bodyLabel.set(SUN, sunLabel.element);
    sunGroup.add(sunLabel);

    // Planets on tilted orbits, strongest closest.
    const orbits: { pivot: THREE.Group; body: THREE.Group; inner: THREE.Group; r: number; angle: number; speed: number }[] = [];
    sys.planets.forEach((p, i) => {
      const c = colorOf(p.folder);
      const sp = num(C, "sys.spacing");
      const r = (R * 2.3 + i * R * 0.62) * sp;
      const pivot = new THREE.Group();
      pivot.rotation.set(THREE.MathUtils.degToRad(((((i * 37) % 34) - 17) / 17) * num(C, "sys.tilt")), i * 2.399, 0);
      scene.add(pivot);
      const ring = new THREE.LineLoop(
        new THREE.BufferGeometry().setFromPoints(new THREE.EllipseCurve(0, 0, r, r).getPoints(128).map((v) => new THREE.Vector3(v.x, 0, v.y))),
        new THREE.LineBasicMaterial({ color: c, transparent: true, opacity: num(C, "sys.orbitRingOpacity") }),
      );
      if (on(C, "sys.orbitRings")) pivot.add(ring);
      const body = new THREE.Group();
      pivot.add(body);
      const rp = num(C, "sys.planetSize") * Math.min(8, 2.6 + Math.sqrt(p.paths.length) * 0.75 + Math.sqrt(p.moons.length) * 0.35);
      const mesh = new THREE.Mesh(sphere, shell(p.id, c));
      mesh.scale.setScalar(rp);
      body.add(mesh);
      body.add(glow(c, rp * 3.2, 0.16));
      body.add(halo(c, rp, (((i * 0.73) % 0.9) - 0.45) * 1.2, 0.3));
      const inner = new THREE.Group();
      body.add(inner);
      placeMoons(inner, p.moons, rp * Math.max(0.2, spread - 0.04), c, Math.max(0.32, rp * 0.08));
      bodyMeshes.push(mesh);
      anchor.set(p.id, mesh);
      info.set(mesh, { body: p });
      const l = label(p.label, `uses ${p.uses} · used ${p.usedBy}×`, "planet");
      l.position.set(0, rp + 1.6, 0);
      bodyLabel.set(p.id, l.element);
      body.add(l);
      body.position.set(Math.cos(i * 1.7) * r, 0, Math.sin(i * 1.7) * r);
      orbits.push({ pivot, body, inner, r, angle: i * 1.7, speed: num(C, "sys.orbitSpeed") * 0.05 * Math.pow((R * 2.3 * sp) / r, 1.5) });
    });

    // Relations: curved lines, plus pulses travelling from user to used.
    const SEG = 24;
    const maxC = Math.max(1, ...sys.links.map((l) => l.count));
    const lineObjs = sys.links.map((l) => {
      const g = new THREE.BufferGeometry();
      g.setAttribute("position", new THREE.BufferAttribute(new Float32Array((SEG + 1) * 3), 3));
      const base = Math.min(1, (0.18 + 0.6 * Math.sqrt(l.count / maxC)) * num(C, "sys.linkOpacity"));
      const m = new THREE.LineBasicMaterial({ color: l.kind === "import" ? IMPORT : CALL, transparent: true, opacity: base, depthWrite: false });
      const line = new THREE.Line(g, m);
      line.frustumCulled = false;
      scene.add(line);
      return { l, line, base };
    });
    const linkOf = new Map<THREE.Object3D, SysLink>(lineObjs.map((o) => [o.line, o.l]));
    const lineList = lineObjs.map((o) => o.line);
    const PULSES = on(C, "sys.pulses") ? Math.min(num(C, "sys.pulseCount"), sys.links.length * 2) : 0;
    const pulseLink = Array.from({ length: PULSES }, (_, i) => i % Math.max(1, sys.links.length));
    const pulsePhase = Array.from({ length: PULSES }, (_, i) => (i * 0.618) % 1);
    const pulseGeo = new THREE.BufferGeometry();
    pulseGeo.setAttribute("position", new THREE.BufferAttribute(new Float32Array(PULSES * 3), 3));
    const pulseCol = new Float32Array(PULSES * 3);
    pulseLink.forEach((li, i) => {
      const c = sys.links[li]?.kind === "import" ? IMPORT : CALL;
      pulseCol.set([c.r, c.g, c.b], i * 3);
    });
    pulseGeo.setAttribute("color", new THREE.BufferAttribute(pulseCol, 3));
    const pulses = new THREE.Points(
      pulseGeo,
      new THREE.PointsMaterial({ size: num(C, "sys.pulseSize"), vertexColors: true, transparent: true, opacity: num(C, "sys.pulseAlpha"), blending: THREE.AdditiveBlending, depthWrite: false }),
    );
    pulses.frustumCulled = false;
    if (sys.links.length && PULSES) scene.add(pulses);

    // What the pointer is on: a moon or a body id.
    let focus: string | null = null;
    let focusLink: SysLink | null = null;
    const touches = (l: SysLink, id: string) => l.from === id || l.to === id || l.fromBody === id || l.toBody === id;
    const lit = (l: SysLink) => (focusLink ? l === focusLink : focus === null || touches(l, focus));

    const a = new THREE.Vector3();
    const b = new THREE.Vector3();
    const ctl = new THREE.Vector3();
    const tmp = new THREE.Vector3();
    const bez = (t: number, out: THREE.Vector3) => {
      const u = 1 - t;
      return out.set(u * u * a.x + 2 * u * t * ctl.x + t * t * b.x, u * u * a.y + 2 * u * t * ctl.y + t * t * b.y, u * u * a.z + 2 * u * t * ctl.z + t * t * b.z);
    };
    const endpoints = (l: SysLink) => {
      (anchor.get(l.from) ?? anchor.get(l.fromBody))!.getWorldPosition(a);
      (anchor.get(l.to) ?? anchor.get(l.toBody))!.getWorldPosition(b);
      tmp.addVectors(a, b).multiplyScalar(0.5);
      const lift = a.distanceTo(b) * num(C, "sys.curve");
      const out = tmp.lengthSq() > 1e-6 ? tmp.clone().normalize() : new THREE.Vector3(0, 1, 0);
      ctl.copy(tmp).addScaledVector(out, lift).add(new THREE.Vector3(0, lift * 0.35, 0));
    };

    const fit = () => {
      const far = (orbits.length ? orbits[orbits.length - 1].r : R * 2) + 12;
      camera.position.set(0, far * 0.75, far * 1.55);
      controls.target.set(0, 0, 0);
      controls.update();
    };
    const kept = camRef.current;
    if (kept && kept.key === sun.id) {
      camera.position.copy(kept.pos);
      controls.target.copy(kept.target);
      controls.update();
    } else fit();
    resetRef.current = fit;

    lastSeq.current = -1;
    lastLive.current = -1;
    const LIVE = new THREE.Color(str(C, "map.liveColor"));
    const liveMoons = new Map<THREE.Mesh, number>();
    const liveBodies = new Map<string, number>();
    const workBodies = new Set<string>();
    const bodyFor = (path: string): string | null => {
      for (const p of sys.planets) if (path === p.id || path.startsWith(`${p.id}/`)) return p.id;
      if (sun.id === WHOLE) return path.includes("/") ? null : SUN;
      return sys.sun.paths.includes(path) ? SUN : null;
    };
    const restyleLive = () => {
      const { edits, who, working } = liveRef.current;
      workBodies.clear();
      for (const [mesh] of liveMoons) {
        const look = moonLook.get(mesh)!;
        const mat = mesh.material as THREE.MeshBasicMaterial;
        mesh.scale.setScalar(look.size);
        mat.color.copy(look.color);
        mat.opacity = look.opacity;
      }
      liveMoons.clear();
      for (const [mesh, look] of moonLook) {
        const at = edits.get(look.path);
        if (at) liveMoons.set(mesh, at);
      }
      const agents = new Map<string, Map<string, number>>(); // body -> agent -> latest
      for (const [path, at] of edits) {
        const b = bodyFor(path);
        if (!b) continue;
        liveBodies.set(b, Math.max(liveBodies.get(b) ?? 0, at));
        const a = who.get(path);
        if (a) {
          const m = agents.get(b) ?? new Map<string, number>();
          m.set(a, Math.max(m.get(a) ?? 0, at));
          agents.set(b, m);
        }
      }
      const busy = new Map<string, Set<string>>(); // body -> agents editing it right now
      for (const [b, m] of agents) busy.set(b, new Set(m.keys()));
      for (const w of working) {
        const b = bodyFor(w.target.split("::")[0]);
        if (!b) continue;
        workBodies.add(b);
        const m = agents.get(b) ?? new Map<string, number>();
        if (!m.has(w.agent)) m.set(w.agent, 0);
        agents.set(b, m);
      }
      for (const [id, el] of bodyLabel) {
        el.querySelector(".sys-live")?.remove();
        const as = agents.get(id);
        el.classList.toggle("live", liveBodies.has(id) && Date.now() - (liveBodies.get(id) ?? 0) < LIVE_MS);
        if (!as) continue;
        const row = document.createElement("div");
        row.className = "sys-live";
        for (const [a] of [...as].sort((x, y) => y[1] - x[1])) {
          const chip = document.createElement("span");
          if (!busy.get(id)?.has(a)) chip.className = "idle";
          chip.appendChild(agentBadge(a));
          const name = document.createElement("em");
          name.textContent = a;
          chip.appendChild(name);
          const file = lastFileRef.current(a, (p) => bodyFor(p) === id);
          if (file) {
            chip.title = `open ${file}`;
            chip.classList.add("go");
            chip.addEventListener("pointerdown", (ev) => ev.stopPropagation());
            chip.addEventListener("click", (ev) => {
              ev.stopPropagation();
              handlers.current.onOpen(file);
            });
          }
          row.appendChild(chip);
        }
        el.appendChild(row);
      }
    };
    const CHANGED = new THREE.Color(str(C, "lin.changed"));
    const RIPPLE = new THREE.Color(str(C, "lin.ripple"));
    const linkPath = (id: string) => (id.includes("::") ? id.split("::")[0] : null);
    let rippleOf = new Set<SysLink>();
    const rippleLink = (l: SysLink) => rippleOf.has(l);
    const bodyKind = new Map<string, "changed" | "hit" | "none">();
    const restyleLineage = () => {
      const lin = impactRef.current;
      // A link carries the change if a rippling file pair runs through it; a cut moon stands for its whole body.
      rippleOf = new Set();
      if (lin && lin.ripple.length) {
        const keys = new Set(lin.ripple.map((r) => `${r.from}>${r.to}`));
        for (const l of sys.links) {
          const a = linkPath(l.from);
          const b = linkPath(l.to);
          const hit =
            a && b
              ? keys.has(`${a}>${b}`)
              : lin.ripple.some((r) => (a ? r.from === a : !!bodyPaths.get(l.fromBody)?.has(r.from)) && (b ? r.to === b : !!bodyPaths.get(l.toBody)?.has(r.to)));
          if (hit) rippleOf.add(l);
        }
      }
      for (const [id, paths] of bodyPaths) {
        const kind = !lin ? "none" : [...paths].some((p) => lin.changed.has(p)) ? "changed" : [...paths].some((p) => lin.hits.has(p)) ? "hit" : "none";
        bodyKind.set(id, kind);
        const m = shells.get(id);
        if (m) {
          m.uniforms.uFlash.value.copy(kind === "hit" ? RIPPLE : CHANGED);
          m.uniforms.uFlashAmt.value = 0;
          m.uniforms.uDim.value = lin && kind === "none" ? Math.max(0.15, num(C, "lin.dim")) : 1;
        }
        const el = bodyLabel.get(id);
        if (el) {
          el.classList.toggle("lin-changed", kind === "changed");
          el.classList.toggle("lin-hit", kind === "hit");
          el.classList.toggle("lin-dim", !!lin && kind === "none");
          el.querySelector(".sys-logos")?.remove();
          if (kind === "changed" && logosRef.current.length) {
            const row = document.createElement("div");
            row.className = "sys-logos";
            for (const src of logosRef.current) {
              const img = document.createElement("img");
              img.src = src;
              row.appendChild(img);
            }
            el.appendChild(row);
          }
        }
      }
      for (const [mesh, look] of moonLook) {
        const mat = mesh.material as THREE.MeshBasicMaterial;
        mesh.scale.setScalar(look.size);
        mat.color.copy(look.color);
        mat.opacity = look.opacity;
        if (!lin) continue;
        if (lin.changed.has(look.path)) mat.opacity = 1;
        else if (lin.hits.has(look.path)) {
          mat.color.copy(RIPPLE);
          mat.opacity = 1;
          mesh.scale.setScalar(look.size * 1.25);
        } else mat.opacity = look.opacity * 0.18;
      }
    };

    // Fly the view to an object.
    let fly: { from: THREE.Vector3; to: THREE.Object3D; t: number } | null = null;

    let last = performance.now();
    let time = 0;
    let raf = 0;
    const frame = (now: number) => {
      const dt = Math.min(0.05, (now - last) / 1000);
      last = now;
      time += dt;
      uTime.value = time;
      if (!stillRef.current) {
        sunInner.rotation.y += dt * 0.06 * num(C, "sys.spin");
        for (const o of orbits) {
          o.angle += dt * o.speed;
          o.body.position.set(Math.cos(o.angle) * o.r, 0, Math.sin(o.angle) * o.r);
          o.inner.rotation.y += dt * 0.12 * num(C, "sys.spin");
        }
      }
      // Live edits: bodies and moons being edited glow in the live color, fading out.
      if (liveSeq.current !== lastLive.current) {
        lastLive.current = liveSeq.current;
        restyleLive();
      }
      const nowMs = Date.now();
      const fast = 0.5 + 0.5 * Math.sin(time * 9);
      for (const [mesh, at] of liveMoons) {
        const k = Math.max(0, 1 - (nowMs - at) / LIVE_MS);
        const look = moonLook.get(mesh)!;
        mesh.scale.setScalar(look.size * (1 + 0.9 * k * (0.6 + 0.4 * fast)));
        const mat = mesh.material as THREE.MeshBasicMaterial;
        mat.color.copy(look.color).lerp(LIVE, k);
        mat.opacity = Math.max(look.opacity, k);
      }
      for (const [id, at] of liveBodies) {
        const m = shells.get(id);
        if (!m) continue;
        const k = Math.max(0, 1 - (nowMs - at) / LIVE_MS);
        m.uniforms.uFlash.value.copy(LIVE);
        m.uniforms.uFlashAmt.value = Math.max(k * (0.55 + 0.45 * fast), workBodies.has(id) ? 0.2 + 0.12 * Math.sin(time * 2.5) : 0);
        if (k === 0) liveBodies.delete(id);
      }
      for (const id of workBodies) {
        if (liveBodies.has(id)) continue;
        const m = shells.get(id);
        if (!m) continue;
        m.uniforms.uFlash.value.copy(LIVE);
        m.uniforms.uFlashAmt.value = 0.2 + 0.12 * Math.sin(time * 2.5);
      }

      // Lineage: what the commit changed blinks, what it reaches is marked.
      const lin = impactRef.current;
      const blink = on(C, "lin.blinkOn") ? 0.5 + 0.5 * Math.sin((time * Math.PI * 1000) / Math.max(150, num(C, "lin.blink"))) : 1;
      if (impactSeq.current !== lastSeq.current) {
        lastSeq.current = impactSeq.current;
        restyleLineage();
      }
      if (lin) {
        for (const [mesh, look] of moonLook) {
          if (!lin.changed.has(look.path)) continue;
          mesh.scale.setScalar(look.size * (1 + 0.55 * blink));
          (mesh.material as THREE.MeshBasicMaterial).color.copy(look.color).lerp(CHANGED, 0.4 + 0.6 * blink);
        }
        for (const [id, m] of shells) {
          const k = bodyKind.get(id);
          m.uniforms.uFlashAmt.value = k === "changed" ? 0.25 + 0.75 * blink : k === "hit" ? 0.55 : 0;
        }
      }
      // Lines and pulses follow the bodies.
      for (const { l, line, base } of lineObjs) {
        endpoints(l);
        const arr = line.geometry.getAttribute("position") as THREE.BufferAttribute;
        for (let s = 0; s <= SEG; s++) {
          bez(s / SEG, tmp);
          arr.setXYZ(s, tmp.x, tmp.y, tmp.z);
        }
        arr.needsUpdate = true;
        const m = line.material as THREE.LineBasicMaterial;
        if (lin) {
          const r = rippleLink(l);
          m.color.copy(r ? RIPPLE : l.kind === "import" ? IMPORT : CALL);
          m.opacity = focusLink || focus !== null ? (lit(l) ? 1 : num(C, "sys.dimOpacity")) : r ? 0.35 + 0.65 * blink : base * 0.12;
        } else {
          m.color.copy(l.kind === "import" ? IMPORT : CALL);
          m.opacity = focus === null && !focusLink ? base : lit(l) ? 1 : num(C, "sys.dimOpacity");
        }
      }
      const pp = pulseGeo.getAttribute("position") as THREE.BufferAttribute;
      for (let i = 0; i < PULSES; i++) {
        const l = sys.links[pulseLink[i]];
        if (!l || !lit(l) || (lin && !rippleLink(l))) {
          pp.setXYZ(i, 0, -1e5, 0);
          continue;
        }
        endpoints(l);
        bez((time * num(C, "sys.pulseSpeed") + pulsePhase[i]) % 1, tmp);
        pp.setXYZ(i, tmp.x, tmp.y, tmp.z);
      }
      pp.needsUpdate = true;

      for (const [id, m] of shells) {
        const hot = focus === id || (focusLink !== null && (focusLink.fromBody === id || focusLink.toBody === id));
        const u = m.uniforms.uGlow;
        u.value += ((hot ? num(C, "sys.hoverGlow") : 1) - u.value) * 0.15;
      }
      if (fly) {
        fly.t = Math.min(1, fly.t + dt * num(C, "sys.fly"));
        fly.to.getWorldPosition(tmp);
        const e = 1 - Math.pow(1 - fly.t, 3);
        const next = fly.from.clone().lerp(tmp, e);
        camera.position.add(next.clone().sub(controls.target));
        controls.target.copy(next);
        if (fly.t >= 1) fly = null;
      }
      controls.update();
      renderer.render(scene, camera);
      labels.render(scene, camera);
      raf = requestAnimationFrame(frame);
    };
    raf = requestAnimationFrame(frame);

    // Pointer: hover shows a card and lights the links; click focuses.
    const ray = new THREE.Raycaster();
    const ndc = new THREE.Vector2();
    const pick = (ev: PointerEvent | MouseEvent) => {
      const r = renderer.domElement.getBoundingClientRect();
      ndc.set(((ev.clientX - r.left) / r.width) * 2 - 1, -((ev.clientY - r.top) / r.height) * 2 + 1);
      ray.setFromCamera(ndc, camera);
      const m = ray.intersectObjects(moonMeshes, false)[0];
      if (m) return { o: m.object, link: null };
      ray.params.Line = { threshold: camera.position.distanceTo(controls.target) * 0.012 * num(C, "sys.pick") };
      for (const l of lineList) l.geometry.computeBoundingSphere();
      const lh = ray.intersectObjects(lineList, false)[0];
      const bh = ray.intersectObjects(bodyMeshes, false)[0];
      if (lh && (!bh || lh.distance < bh.distance)) return { o: lh.object, link: linkOf.get(lh.object) ?? null };
      return bh ? { o: bh.object, link: null } : null;
    };
    const bodyName = (id: string) => (id === SUN ? sys.sun.label : (sys.planets.find((p) => p.id === id)?.label ?? id));
    const onMove = (ev: PointerEvent) => {
      const hit = pick(ev);
      const o = hit?.o ?? null;
      const it = o ? info.get(o) : undefined;
      const r = renderer.domElement.getBoundingClientRect();
      focusLink = hit?.link ?? null;
      if (hit?.link) {
        const l = hit.link;
        focus = null;
        setHover({
          x: ev.clientX - r.left,
          y: ev.clientY - r.top,
          title: `${moonName(l.from)} → ${moonName(l.to)}`,
          lines: [
            `${l.kind === "import" ? "imports" : "calls"}${l.count > 1 ? ` ×${l.count}` : ""}${l.guess ? " · matched by name (a guess)" : ""}`,
            `${bodyName(l.fromBody)} → ${bodyName(l.toBody)}`,
            "click: details · double-click: open the used code",
          ],
        });
      } else if (it?.moon) {
        const m = it.moon;
        const ins = sys.links.filter((l) => l.to === m.id).reduce((n, l) => n + l.count, 0);
        const outs = sys.links.filter((l) => l.from === m.id).reduce((n, l) => n + l.count, 0);
        focus = m.id;
        setHover({ x: ev.clientX - r.left, y: ev.clientY - r.top, title: m.symbol ?? m.label, lines: [m.path, `${m.role === "api" ? "API" : "reaches out"} · used ${ins}× · uses ${outs}×`] });
      } else if (it?.body) {
        const bd = it.body;
        focus = bd.id;
        setHover({
          x: ev.clientX - r.left,
          y: ev.clientY - r.top,
          title: bd.label,
          lines: [`${bd.paths.length} linked files`, `uses ${bd.uses}× · used ${bd.usedBy}×`],
        });
      } else {
        focus = null;
        setHover(null);
      }
      renderer.domElement.style.cursor = o ? "pointer" : "grab";
    };
    const onLeave = () => {
      focus = null;
      focusLink = null;
      setHover(null);
    };
    let downAt = { x: 0, y: 0 };
    const onDown = (ev: PointerEvent) => (downAt = { x: ev.clientX, y: ev.clientY });
    const onClick = (ev: MouseEvent) => {
      if (Math.hypot(ev.clientX - downAt.x, ev.clientY - downAt.y) > 4) return; // a drag
      const hit = pick(ev);
      if (hit?.link) {
        handlers.current.setPicked(null);
        handlers.current.setPickedLink(hit.link);
        return;
      }
      const o = hit?.o;
      const it = o ? info.get(o) : undefined;
      if (!o || !it) return;
      fly = { from: controls.target.clone(), to: o, t: 0 };
      if (it.body) {
        handlers.current.setPickedLink(null);
        handlers.current.setPicked(it.body);
      }
    };
    const onDbl = (ev: MouseEvent) => {
      const hit = pick(ev);
      if (hit?.link) {
        if (hit.link.to.includes("::")) handlers.current.onOpen(hit.link.to.split("::")[0]);
        return;
      }
      const o = hit?.o;
      const it = o ? info.get(o) : undefined;
      if (it?.moon) handlers.current.onOpen(it.moon.path);
      else if (it?.body && it.body.id !== SUN) {
        // That planet becomes the sun.
        const key = it.body.id;
        const paths = graph.files.map((f) => f.path).filter((p) => p === key || p.startsWith(`${key}/`));
        handlers.current.onFocus({ id: key, label: it.body.label, paths: paths.length ? paths : it.body.paths });
      }
    };
    const el = renderer.domElement;
    el.addEventListener("pointermove", onMove);
    el.addEventListener("pointerleave", onLeave);
    el.addEventListener("pointerdown", onDown);
    el.addEventListener("click", onClick);
    el.addEventListener("dblclick", onDbl);
    const onCtx = (ev: MouseEvent) => {
      ev.preventDefault();
      const hit = pick(ev);
      if (hit?.link) return handlers.current.linkMenu(hit.link, ev.clientX, ev.clientY);
      const it = hit?.o ? info.get(hit.o) : undefined;
      if (it?.moon) handlers.current.moonMenu(it.moon, ev.clientX, ev.clientY);
    };
    el.addEventListener("contextmenu", onCtx);

    const ro = new ResizeObserver(() => {
      camera.aspect = W() / H();
      camera.updateProjectionMatrix();
      renderer.setSize(W(), H());
      labels.setSize(W(), H());
    });
    ro.observe(host);

    return () => {
      camRef.current = { key: sun.id, pos: camera.position.clone(), target: controls.target.clone() };
      cancelAnimationFrame(raf);
      ro.disconnect();
      el.removeEventListener("pointermove", onMove);
      el.removeEventListener("pointerleave", onLeave);
      el.removeEventListener("pointerdown", onDown);
      el.removeEventListener("click", onClick);
      el.removeEventListener("dblclick", onDbl);
      el.removeEventListener("contextmenu", onCtx);
      controls.dispose();
      scene.traverse((o) => {
        const m = o as THREE.Mesh;
        if (m.geometry && m.geometry !== sphere && m.geometry !== small) m.geometry.dispose();
        const mat = m.material as THREE.Material | THREE.Material[] | undefined;
        if (Array.isArray(mat)) mat.forEach((x) => x.dispose());
        else mat?.dispose();
      });
      sphere.dispose();
      small.dispose();
      glowTex.dispose();
      renderer.dispose();
      host.removeChild(renderer.domElement);
      host.removeChild(labels.domElement);
    };
  }, [sys, graph, sun, sysKey]);

  const pickedLinks = picked ? sys.links.filter((l) => l.fromBody === picked.id || l.toBody === picked.id) : [];
  const bodyName = (id: string) => (id === SUN ? sys.sun.label : (sys.planets.find((p) => p.id === id)?.label ?? id));
  const openable = (id: string) => (id.includes("::") ? id.split("::")[0] : null);
  const end = (id: string, role: string) => {
    const path = openable(id);
    return (
      <div className="sys-end">
        <em>{role}</em>
        {path ? <a onClick={() => onOpen(path)}>{moonName(id)}</a> : <b>{moonName(id)}</b>}
        <span>{path ?? bodyName(id)}</span>
      </div>
    );
  };
  const pairLinks = pickedLink
    ? sys.links.filter(
        (l) =>
          l !== pickedLink &&
          ((l.fromBody === pickedLink.fromBody && l.toBody === pickedLink.toBody) || (l.fromBody === pickedLink.toBody && l.toBody === pickedLink.fromBody)),
      )
    : [];
  const toggleStill = () =>
    setStill((s) => {
      localStorage.setItem("hacx.sys.still", s ? "0" : "1");
      return !s;
    });

  return (
    <div className="sys">
      <div ref={box} className="sys-canvas" />
      <nav className="map-crumbs">
        <button onClick={onClose}>‹ back to map</button>
        <b className="pair-title">{sun.id === WHOLE ? `◍ ${sys.sun.label} · whole repository` : `☉ ${sys.sun.label}`}</b>
        <em>
          {sys.planets.length} planets · {sys.links.length} relations
          {sys.hidden.planets > 0 && ` · ${sys.hidden.planets} smaller planets left out`}
        </em>
        {onLineage && (
          <button className={`sys-btn${lineage ? " here" : ""}`} onClick={onLineage} title="step through commits: what each changed blinks, what it reaches turns red">
            ⟲ lineage
          </button>
        )}
        <button className={`sys-btn${still ? " here" : ""}`} onClick={toggleStill} title="stop or start the orbits and spinning; pulses keep flowing">
          {still ? "⟳ start rotation" : "⏸ stop rotation"}
        </button>
        <button className="sys-btn" onClick={() => resetRef.current()}>
          ⤢ reset view
        </button>
      </nav>
      {(feed.length > 0 || working.length > 0) && (
        <div className="sys-feed">
          <b>live</b>
          {working.map((w) => (
            <div key={`${w.agent}>${w.target}`} className="work">
              <span className="sys-feed-who">
                {logoData(w.agent) ? <img src={logoData(w.agent)!} alt="" /> : <i style={{ background: agentColor(w.agent) }}>{w.agent[0]?.toUpperCase()}</i>}
                {w.agent}
              </span>
              <span>
                working on <code>{w.target}</code>
                {w.note && ` · ${w.note}`}
                {(() => {
                  const f = lastFileOf(w.agent, w.target) ?? (/\.[a-z0-9]+$/i.test(w.target.split("::")[0]) ? w.target.split("::")[0] : null);
                  return f ? (
                    <a className="sys-go" title={`open ${f}`} onClick={() => onOpen(f)}>
                      → {f}
                    </a>
                  ) : null;
                })()}
              </span>
              <time>{Math.max(0, nowS - w.seen)}s</time>
            </div>
          ))}
          {feed.map(([path, e]) => (
            <div key={path} className={Date.now() - e.at < LIVE_MS ? "now" : ""}>
              <span className="sys-feed-who">
                {logoData(e.agent) ? <img src={logoData(e.agent)!} alt="" /> : <i style={{ background: agentColor(e.agent) }}>{e.agent[0]?.toUpperCase()}</i>}
                {e.agent}
              </span>
              <a title={`open ${path}`} onClick={() => onOpen(path)}>{path}</a>
              {e.symbols.length > 0 && <em>{e.symbols.slice(0, 3).map((s) => s.split("::").pop()).join(", ")}{e.symbols.length > 3 ? ` +${e.symbols.length - 3}` : ""}</em>}
              <time>{Math.max(0, Math.round((Date.now() - e.at) / 1000))}s</time>
            </div>
          ))}
        </div>
      )}
      {menu && <ContextMenu menu={menu} onClose={closeMenu} />}
      {hover && (
        <div className="sys-tip" style={{ left: hover.x + 14, top: hover.y + 12 }}>
          <b>{hover.title}</b>
          {hover.lines.map((l, i) => (
            <span key={i}>{l}</span>
          ))}
        </div>
      )}
      {picked && (
        <div className="map-pair sys-panel">
          <div className="pair-head">
            <b>{picked.label}</b>
            <button className="small" onClick={() => setPicked(null)}>
              ×
            </button>
          </div>
          {picked.id !== SUN && (
            <div className="pair-rel">
              uses {picked.uses}× · used {picked.usedBy}× · double-click it to make it the sun
            </div>
          )}
          {pickedLinks.slice(0, 160).map((l) => (
            <div key={l.id} className={`pair-rel ${l.kind}${l.guess ? " guess" : ""}`}>
              <a onClick={() => { setPicked(null); setPickedLink(l); }}>{moonName(l.from)} → {moonName(l.to)}</a>
              {l.count > 1 && <em> ×{l.count}</em>}
            </div>
          ))}
        </div>
      )}
      {pickedLink && (
        <div className="map-pair sys-panel">
          <div className="pair-head">
            <b>
              {pickedLink.kind === "import" ? "import" : "call"}
              {pickedLink.count > 1 ? ` ×${pickedLink.count}` : ""}
            </b>
            <button className="small" onClick={() => setPickedLink(null)}>
              ×
            </button>
          </div>
          <div className="pair-rel">
            {bodyName(pickedLink.fromBody)} → {bodyName(pickedLink.toBody)}
            {pickedLink.guess && " · matched by name only, so a guess"}
          </div>
          {end(pickedLink.from, "user")}
          <div className={`sys-arrow ${pickedLink.kind}`}>↓ {pickedLink.kind === "import" ? "imports" : "calls"}</div>
          {end(pickedLink.to, "used")}
          {pairLinks.length > 0 && <div className="pair-rel sys-sub">other relations between these two · {pairLinks.length}</div>}
          {pairLinks.slice(0, 120).map((l) => (
            <div key={l.id} className={`pair-rel ${l.kind}${l.guess ? " guess" : ""}`}>
              <a onClick={() => setPickedLink(l)}>
                {moonName(l.from)} → {moonName(l.to)}
              </a>
              {l.count > 1 && <em> ×{l.count}</em>}
            </div>
          ))}
        </div>
      )}
      {on(S, "sys.legend") && (
      <div className="sys-legend">
        <span>
          <i className="dot api" /> API used from outside
        </span>
        <span>
          <i className="dot caller" /> reaches out
        </span>
        <span style={{ color: "#60a5fa" }}>— imports</span>
        <span style={{ color: "#f472b6" }}>— calls</span>
        <span>pulses travel from user to used</span>
      </div>
      )}
      <div className="map-hint" style={on(S, "sys.legend") ? undefined : { display: "none" }}>drag: orbit · right-drag: pan · wheel: zoom to cursor · click: fly to · click a line: that relation · double-click a planet: make it the sun · a moon: open code</div>
    </div>
  );
}
