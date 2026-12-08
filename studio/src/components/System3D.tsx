import { useEffect, useMemo, useRef, useState } from "react";
import * as THREE from "three";
import { OrbitControls } from "three/examples/jsm/controls/OrbitControls.js";
import { CSS2DObject, CSS2DRenderer } from "three/examples/jsm/renderers/CSS2DRenderer.js";
import { dirColor, type Graph } from "../api";
import type { Side } from "../mapModel";
import { buildSystem, SUN, type Body, type Moon, type SysLink } from "../systemModel";

interface Props {
  graph: Graph;
  sun: Side;
  onClose: () => void;
  onOpen: (path: string) => void;
  /** Make another part of the code the sun. */
  onFocus: (side: Side) => void;
}

const IMPORT = new THREE.Color("#60a5fa");
const CALL = new THREE.Color("#f472b6");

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
export default function System3D({ graph, sun, onClose, onOpen, onFocus }: Props) {
  const box = useRef<HTMLDivElement>(null);
  const sys = useMemo(() => buildSystem(graph, sun), [graph, sun]);
  const [hover, setHover] = useState<Hover | null>(null);
  const [picked, setPicked] = useState<Body | null>(null);
  const [paused, setPaused] = useState(false);
  const pausedRef = useRef(false);
  pausedRef.current = paused;
  const resetRef = useRef<() => void>(() => {});
  const handlers = useRef({ onOpen, onFocus, setPicked });
  handlers.current = { onOpen, onFocus, setPicked };

  useEffect(() => {
    const host = box.current;
    if (!host) return;
    const W = () => host.clientWidth || 800;
    const H = () => host.clientHeight || 600;

    const renderer = new THREE.WebGLRenderer({ antialias: true, alpha: true });
    renderer.setPixelRatio(Math.min(2, window.devicePixelRatio));
    renderer.setSize(W(), H());
    host.appendChild(renderer.domElement);
    const labels = new CSS2DRenderer();
    labels.setSize(W(), H());
    labels.domElement.className = "sys-labels";
    host.appendChild(labels.domElement);

    const scene = new THREE.Scene();
    scene.fog = new THREE.FogExp2(0x07070b, 0.0022);
    const camera = new THREE.PerspectiveCamera(50, W() / H(), 0.1, 6000);
    const controls = new OrbitControls(camera, renderer.domElement);
    controls.enableDamping = true;
    controls.dampingFactor = 0.08;
    controls.zoomSpeed = 1.4;
    controls.zoomToCursor = true;

    scene.add(new THREE.AmbientLight(0xffffff, 0.55));
    const key = new THREE.DirectionalLight(0xffffff, 1.1);
    key.position.set(60, 120, 80);
    scene.add(key);
    scene.add(new THREE.PointLight(0xffffff, 2.2, 0, 0));

    // A faint starfield for depth.
    {
      const n = 900;
      const pos = new Float32Array(n * 3);
      for (let i = 0; i < n; i++) {
        const v = new THREE.Vector3().randomDirection().multiplyScalar(700 + Math.random() * 900);
        pos.set([v.x, v.y, v.z], i * 3);
      }
      const g = new THREE.BufferGeometry();
      g.setAttribute("position", new THREE.BufferAttribute(pos, 3));
      scene.add(new THREE.Points(g, new THREE.PointsMaterial({ color: 0x6b6b80, size: 1.4, sizeAttenuation: false, fog: false })));
    }

    const glass = (c: THREE.Color, opacity: number) =>
      new THREE.MeshStandardMaterial({
        color: c,
        emissive: c,
        emissiveIntensity: 0.22,
        transparent: true,
        opacity,
        roughness: 0.15,
        metalness: 0.1,
        depthWrite: false,
        side: THREE.DoubleSide,
      });
    const rim = (c: THREE.Color) =>
      new THREE.MeshBasicMaterial({ color: c, transparent: true, opacity: 0.1, side: THREE.BackSide, blending: THREE.AdditiveBlending, depthWrite: false });
    const sphere = new THREE.SphereGeometry(1, 48, 32);
    const small = new THREE.SphereGeometry(1, 16, 12);

    // Everything clickable, by kind.
    const moonMeshes: THREE.Mesh[] = [];
    const bodyMeshes: THREE.Mesh[] = [];
    const anchor = new Map<string, THREE.Object3D>(); // moon or body id -> object
    const info = new Map<THREE.Object3D, { body?: Body; moon?: Moon }>();

    const label = (text: string, sub: string, cls: string) => {
      const d = document.createElement("div");
      d.className = `sys-label ${cls}`;
      d.innerHTML = `<b></b><span></span>`;
      (d.firstChild as HTMLElement).textContent = text;
      (d.lastChild as HTMLElement).textContent = sub;
      return new CSS2DObject(d);
    };

    const placeMoons = (parent: THREE.Object3D, moons: Moon[], r: number, c: THREE.Color, scale: number) => {
      const maxW = Math.max(1, ...moons.map((m) => m.weight));
      fibonacci(moons.length, r).forEach((p, i) => {
        const m = moons[i];
        const size = scale * (0.45 + 0.75 * Math.sqrt(m.weight / maxW));
        const mat = new THREE.MeshStandardMaterial({
          color: m.role === "api" ? c.clone().lerp(new THREE.Color(0xffffff), 0.35) : c.clone().multiplyScalar(0.55),
          emissive: c,
          emissiveIntensity: m.role === "api" ? 0.7 : 0.2,
          roughness: 0.35,
        });
        const mesh = new THREE.Mesh(small, mat);
        mesh.scale.setScalar(size);
        mesh.position.copy(p);
        parent.add(mesh);
        moonMeshes.push(mesh);
        anchor.set(m.id, mesh);
        info.set(mesh, { moon: m });
      });
    };

    // The sun.
    const sunColor = color3(sys.sun.folder);
    const R = Math.min(24, 10 + Math.sqrt(sys.sun.moons.length) * 1.1);
    const sunGroup = new THREE.Group();
    scene.add(sunGroup);
    const sunMesh = new THREE.Mesh(sphere, glass(sunColor, 0.13));
    sunMesh.scale.setScalar(R);
    sunGroup.add(sunMesh);
    const sunRim = new THREE.Mesh(sphere, rim(sunColor));
    sunRim.scale.setScalar(R * 1.05);
    sunGroup.add(sunRim);
    const core = new THREE.Mesh(small, new THREE.MeshBasicMaterial({ color: sunColor }));
    core.scale.setScalar(R * 0.07);
    sunGroup.add(core);
    const sunInner = new THREE.Group();
    sunGroup.add(sunInner);
    placeMoons(sunInner, sys.sun.moons, R * 0.68, sunColor, Math.max(0.55, R * 0.045));
    bodyMeshes.push(sunMesh);
    anchor.set(SUN, core);
    info.set(sunMesh, { body: sys.sun });
    const sunLabel = label(sys.sun.label, `${sys.sun.paths.length} files · ${sys.sun.moons.filter((m) => m.role === "api").length} APIs used outside`, "sun");
    sunLabel.position.set(0, R + 3, 0);
    sunGroup.add(sunLabel);

    // Planets on tilted orbits, strongest closest.
    const orbits: { pivot: THREE.Group; body: THREE.Group; inner: THREE.Group; r: number; angle: number; speed: number }[] = [];
    sys.planets.forEach((p, i) => {
      const c = color3(p.folder);
      const r = R * 2.3 + i * R * 0.62;
      const pivot = new THREE.Group();
      pivot.rotation.set(THREE.MathUtils.degToRad(((i * 37) % 34) - 17), i * 2.399, 0);
      scene.add(pivot);
      const ring = new THREE.LineLoop(
        new THREE.BufferGeometry().setFromPoints(new THREE.EllipseCurve(0, 0, r, r).getPoints(128).map((v) => new THREE.Vector3(v.x, 0, v.y))),
        new THREE.LineBasicMaterial({ color: c, transparent: true, opacity: 0.13 }),
      );
      pivot.add(ring);
      const body = new THREE.Group();
      pivot.add(body);
      const rp = Math.min(8, 2.6 + Math.sqrt(p.paths.length) * 0.75 + Math.sqrt(p.moons.length) * 0.35);
      const mesh = new THREE.Mesh(sphere, glass(c, 0.16));
      mesh.scale.setScalar(rp);
      body.add(mesh);
      const pr = new THREE.Mesh(sphere, rim(c));
      pr.scale.setScalar(rp * 1.07);
      body.add(pr);
      const inner = new THREE.Group();
      body.add(inner);
      placeMoons(inner, p.moons, rp * 0.62, c, Math.max(0.32, rp * 0.08));
      bodyMeshes.push(mesh);
      anchor.set(p.id, mesh);
      info.set(mesh, { body: p });
      const l = label(p.label, `uses ${p.uses} · used by ${p.usedBy}`, "planet");
      l.position.set(0, rp + 1.6, 0);
      body.add(l);
      orbits.push({ pivot, body, inner, r, angle: i * 1.7, speed: 0.05 * Math.pow((R * 2.3) / r, 1.5) });
    });

    // Relations: curved lines, plus pulses travelling from user to used.
    const SEG = 24;
    const maxC = Math.max(1, ...sys.links.map((l) => l.count));
    const lineObjs = sys.links.map((l) => {
      const g = new THREE.BufferGeometry();
      g.setAttribute("position", new THREE.BufferAttribute(new Float32Array((SEG + 1) * 3), 3));
      const base = 0.18 + 0.6 * Math.sqrt(l.count / maxC);
      const m = new THREE.LineBasicMaterial({ color: l.kind === "import" ? IMPORT : CALL, transparent: true, opacity: base, depthWrite: false });
      const line = new THREE.Line(g, m);
      line.frustumCulled = false;
      scene.add(line);
      return { l, line, base };
    });
    const PULSES = Math.min(240, sys.links.length * 2);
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
      new THREE.PointsMaterial({ size: 1.6, vertexColors: true, transparent: true, opacity: 0.95, blending: THREE.AdditiveBlending, depthWrite: false }),
    );
    pulses.frustumCulled = false;
    if (sys.links.length) scene.add(pulses);

    // What the pointer is on: a moon or a body id.
    let focus: string | null = null;
    const touches = (l: SysLink, id: string) => l.from === id || l.to === id || l.fromBody === id || l.toBody === id;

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
      const lift = a.distanceTo(b) * 0.22;
      const out = tmp.lengthSq() > 1e-6 ? tmp.clone().normalize() : new THREE.Vector3(0, 1, 0);
      ctl.copy(tmp).addScaledVector(out, lift).add(new THREE.Vector3(0, lift * 0.35, 0));
    };

    const fit = () => {
      const far = (orbits.length ? orbits[orbits.length - 1].r : R * 2) + 12;
      camera.position.set(0, far * 0.75, far * 1.55);
      controls.target.set(0, 0, 0);
      controls.update();
    };
    fit();
    resetRef.current = fit;

    // Fly the view to an object.
    let fly: { from: THREE.Vector3; to: THREE.Object3D; t: number } | null = null;

    let last = performance.now();
    let time = 0;
    let raf = 0;
    const frame = (now: number) => {
      const dt = Math.min(0.05, (now - last) / 1000);
      last = now;
      if (!pausedRef.current) {
        time += dt;
        sunInner.rotation.y += dt * 0.06;
        for (const o of orbits) {
          o.angle += dt * o.speed;
          o.body.position.set(Math.cos(o.angle) * o.r, 0, Math.sin(o.angle) * o.r);
          o.inner.rotation.y += dt * 0.12;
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
        m.opacity = focus === null ? base : touches(l, focus) ? 1 : 0.04;
      }
      const pp = pulseGeo.getAttribute("position") as THREE.BufferAttribute;
      for (let i = 0; i < PULSES; i++) {
        const l = sys.links[pulseLink[i]];
        if (!l || (focus !== null && !touches(l, focus))) {
          pp.setXYZ(i, 0, -1e5, 0);
          continue;
        }
        endpoints(l);
        bez((time * 0.35 + pulsePhase[i]) % 1, tmp);
        pp.setXYZ(i, tmp.x, tmp.y, tmp.z);
      }
      pp.needsUpdate = true;

      if (fly) {
        fly.t = Math.min(1, fly.t + dt * 2.2);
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
      if (m) return m.object;
      const hit = ray.intersectObjects(bodyMeshes, false)[0];
      return hit?.object ?? null;
    };
    const onMove = (ev: PointerEvent) => {
      const o = pick(ev);
      const it = o ? info.get(o) : undefined;
      const r = renderer.domElement.getBoundingClientRect();
      if (it?.moon) {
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
          lines: bd.id === SUN ? [`${bd.paths.length} files`] : [`${bd.paths.length} linked files`, `uses the sun ${bd.uses}× · used by it ${bd.usedBy}×`],
        });
      } else {
        focus = null;
        setHover(null);
      }
      renderer.domElement.style.cursor = o ? "pointer" : "grab";
    };
    const onLeave = () => {
      focus = null;
      setHover(null);
    };
    let downAt = { x: 0, y: 0 };
    const onDown = (ev: PointerEvent) => (downAt = { x: ev.clientX, y: ev.clientY });
    const onClick = (ev: MouseEvent) => {
      if (Math.hypot(ev.clientX - downAt.x, ev.clientY - downAt.y) > 4) return; // a drag
      const o = pick(ev);
      const it = o ? info.get(o) : undefined;
      if (!o || !it) return;
      fly = { from: controls.target.clone(), to: o, t: 0 };
      if (it.body) handlers.current.setPicked(it.body);
    };
    const onDbl = (ev: MouseEvent) => {
      const o = pick(ev);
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

    const ro = new ResizeObserver(() => {
      camera.aspect = W() / H();
      camera.updateProjectionMatrix();
      renderer.setSize(W(), H());
      labels.setSize(W(), H());
    });
    ro.observe(host);

    return () => {
      cancelAnimationFrame(raf);
      ro.disconnect();
      el.removeEventListener("pointermove", onMove);
      el.removeEventListener("pointerleave", onLeave);
      el.removeEventListener("pointerdown", onDown);
      el.removeEventListener("click", onClick);
      el.removeEventListener("dblclick", onDbl);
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
      renderer.dispose();
      host.removeChild(renderer.domElement);
      host.removeChild(labels.domElement);
    };
  }, [sys, graph]);

  const pickedLinks = picked ? sys.links.filter((l) => l.fromBody === picked.id || l.toBody === picked.id) : [];
  const moonName = (id: string) => {
    const [path, sym] = id.split("::");
    return sym ? `${sym}` : (path.split("/").pop() ?? path);
  };

  return (
    <div className="sys">
      <div ref={box} className="sys-canvas" />
      <nav className="map-crumbs">
        <button onClick={onClose}>‹ back to map</button>
        <b className="pair-title">☉ {sys.sun.label}</b>
        <em>
          {sys.planets.length} planets · {sys.links.length} relations
          {sys.hidden.planets > 0 && ` · ${sys.hidden.planets} smaller planets left out`}
        </em>
        <button className="sys-btn" onClick={() => setPaused((p) => !p)}>
          {paused ? "▶ orbit" : "❚❚ pause"}
        </button>
        <button className="sys-btn" onClick={() => resetRef.current()}>
          ⤢ reset view
        </button>
      </nav>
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
              uses the sun {picked.uses}× · used by it {picked.usedBy}× · double-click it to make it the sun
            </div>
          )}
          {pickedLinks.slice(0, 160).map((l) => (
            <div key={l.id} className={`pair-rel ${l.kind}${l.guess ? " guess" : ""}`}>
              <a onClick={() => onOpen(l.from.split("::")[0])}>{moonName(l.from)}</a> → <a onClick={() => onOpen(l.to.split("::")[0])}>{moonName(l.to)}</a>
              {l.count > 1 && <em> ×{l.count}</em>}
            </div>
          ))}
        </div>
      )}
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
      <div className="map-hint">drag: orbit · right-drag: pan · wheel: zoom to cursor · click: fly to · double-click a planet: make it the sun · a moon: open code</div>
    </div>
  );
}
