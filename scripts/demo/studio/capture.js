// Record a Studio session for docs/studio.gif: 3D system, lineage, live agents.
//
// Setup, from this folder (all of it is ignored by git):
//   git clone ../../.. hacx          a throwaway clone (rewrite its author emails
//                                    if they should not appear in the GIF)
//   hxd --repo hacx --port 7471      the daemon, left running
//   (cd ../../../studio && npx vite) Studio's dev server on 127.0.0.1:1420
//   npm i playwright-core            drives the installed Chrome
// Then: node capture.js && python render_studio.py ../../../docs/studio.gif
//
// Writes video/*.jpg (Chrome screencast frames), frames.json (their times) and
// marks.json (scene start/end seconds from page open).
const { chromium } = require("playwright-core");
const { spawn } = require("child_process");
const fs = require("fs");
const dir = __dirname;
const info = JSON.parse(fs.readFileSync(dir + "/hacx/.hacx/daemon.json", "utf8"));
const url = `http://127.0.0.1:1420/?port=${info.port}&token=${info.token}&root=hacx`;

(async () => {
  fs.rmSync(dir + "/video", { recursive: true, force: true });
  const browser = await chromium.launch({
    executablePath: "C:/Program Files/Google/Chrome/Application/chrome.exe",
    args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--ignore-gpu-blocklist"],
  });
  const size = { width: 1280, height: 760 };
  const ctx = await browser.newContext({ viewport: size });
  const page = await ctx.newPage();
  fs.mkdirSync(dir + "/video");
  const t0 = Date.now();
  const frames = [];
  const cdp = await ctx.newCDPSession(page);
  cdp.on("Page.screencastFrame", (f) => {
    const name = `f${String(frames.length).padStart(5, "0")}.jpg`;
    fs.writeFileSync(`${dir}/video/${name}`, Buffer.from(f.data, "base64"));
    frames.push({ name, t: (Date.now() - t0) / 1000 });
    cdp.send("Page.screencastFrameAck", { sessionId: f.sessionId }).catch(() => {});
  });
  await cdp.send("Page.startScreencast", { format: "jpeg", quality: 92, maxWidth: size.width, maxHeight: size.height });
  const marks = {};
  const mark = (k) => (marks[k] = (Date.now() - t0) / 1000);
  const btn = (re) => page.getByRole("button", { name: re }).first().click();
  const wait = (ms) => page.waitForTimeout(ms);

  await page.goto(url);
  await wait(5000);
  await page.getByText("explore.rs", { exact: true }).first().click();
  await wait(1200);
  await btn(/3D system/);
  await wait(2500);

  mark("a0"); // 3D system
  await wait(6000);
  mark("a1");

  await btn(/lineage/);
  await wait(1500);
  // Start at an older commit that touched many engine files, then replay forward.
  const sel = page.locator("select").filter({ hasText: "Phase 7: close the known gaps" }).first();
  const v = await sel.evaluate((s) => [...s.options].find((o) => o.text.includes("Phase 7: close the known gaps")).value);
  await sel.selectOption(v);
  await wait(1500);
  mark("b0"); // lineage
  for (let i = 0; i < 7; i++) {
    await btn(/^›$/);
    await wait(1300);
  }
  mark("b1");
  await btn(/lineage/);
  await wait(800);

  const agents = spawn("bash", [dir + "/agents.sh", "30"], { stdio: "ignore" });
  await wait(4000);
  mark("c0"); // live, 3D
  await wait(6000);
  mark("c1");

  agents.kill();
  await cdp.send("Page.stopScreencast");
  fs.writeFileSync(dir + "/frames.json", JSON.stringify(frames));
  await ctx.close();
  await browser.close();
  fs.writeFileSync(dir + "/marks.json", JSON.stringify(marks, null, 1));
  console.log(marks);
})();
