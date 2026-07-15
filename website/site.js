/* DevType landing — vanilla JS conversion of the design's DCLogic behaviors.
   Day/night sky cycle, seeded terrain, cursor-tracking slime eyes, click
   rewards, parallax, scroll-progress slime, pause control, 404 screen.
   Honours prefers-reduced-motion exactly as designed. */
(() => {
  "use strict";
  const $ = (s, r = document) => r.querySelector(s);
  const REDUCE = window.matchMedia("(prefers-reduced-motion: reduce)").matches;

  // ---- seeded RNG: mulberry32 ------------------------------------------
  function mulberry32(a) {
    return function () {
      a |= 0; a = (a + 0x6d2b79f5) | 0;
      let t = Math.imul(a ^ (a >>> 15), 1 | a);
      t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
      return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
    };
  }
  const SEED = 0x5eed1e;

  // ---- WHY cards --------------------------------------------------------
  const FEATURES = [
    { t: "Sound Types", b: "A type system that never lies. If it compiles, the shapes line up.", c: "#3f83e6", shape: "" },
    { t: "Honest Errors", b: "Messages that point at the real cause, in plain language.", c: "#e0556b", shape: "circle" },
    { t: "Instant Rebuilds", b: "Incremental compiles measured in milliseconds, not seconds.", c: "#f2b134", shape: "diamond" },
    { t: "Readable Output", b: "Emits JavaScript you could have written yourself.", c: "#49c07c", shape: "" },
    { t: "Built-in Bundler", b: "One command from source to a single shipped file.", c: "#8b6fe0", shape: "" },
    { t: "Tiny Footprint", b: "No runtime. Zero dependencies added to your bundle.", c: "#39c2c9", shape: "circle" },
  ];
  (function buildCards() {
    const host = $("#whyCards");
    if (!host) return;
    for (const f of FEATURES) {
      const card = document.createElement("div");
      card.className = "card";
      card.innerHTML =
        `<div class="icon-box" style="background:${f.c}"><span class="icon-shape ${f.shape}"></span></div>` +
        `<h3>${f.t}</h3><p>${f.b}</p>`;
      host.appendChild(card);
    }
  })();

  // ---- terrain: buildWorld(seed) ---------------------------------------
  function buildWorld(seed) {
    const rng = mulberry32(seed);
    const N = 46, cols = [];
    let raisedRun = 0;
    for (let i = 0; i < N; i++) {
      if (raisedRun > 0) { raisedRun--; }
      else if (rng() < 0.3) { raisedRun = 1 + Math.floor(rng() * 4); }
      const raised = raisedRun > 0;
      let deco = null;
      const r = rng();
      if (r < 0.06) deco = ["assets/t28.png", "assets/t29.png"][Math.floor(rng() * 2)];
      else if (r < 0.26) deco = ["assets/p124.png", "assets/p125.png", "assets/p128.png"][Math.floor(rng() * 3)];
      cols.push({ h: raised ? 146 : 100, deco });
    }
    return cols;
  }
  (function buildGround() {
    const strip = $("#groundStrip");
    if (!strip) return;
    const world = buildWorld(SEED);
    const makeCol = (col) => {
      const el = document.createElement("div");
      el.className = "gcol";
      const dirtH = col.h - 46;
      el.innerHTML =
        (col.deco ? `<img class="deco pixel" src="${col.deco}" alt="">` : "") +
        `<span class="cap"></span>` +
        `<span class="dirt" style="height:${dirtH}px"></span>`;
      return el;
    };
    // two duplicated runs so `walk` (translateX -50%) loops seamlessly
    for (let pass = 0; pass < 2; pass++)
      for (const col of world) strip.appendChild(makeCol(col));

    // fireflies
    const ground = $("#ground");
    for (let i = 0; i < 4; i++) {
      const f = document.createElement("div");
      f.className = "firefly";
      f.style.left = 12 + Math.random() * 76 + "%";
      f.style.bottom = 40 + Math.random() * 90 + "px";
      f.style.background = i % 2 ? "var(--accent)" : "var(--ice)";
      f.style.boxShadow = `0 0 6px 2px ${i % 2 ? "rgba(255,166,61,.7)" : "rgba(143,211,255,.7)"}`;
      f.style.animationDuration = (5.5 + Math.random() * 1.9).toFixed(1) + "s";
      f.style.animationDelay = (-Math.random() * 5).toFixed(1) + "s";
      ground.appendChild(f);
    }
  })();

  // ---- stars ------------------------------------------------------------
  (function buildStars() {
    const host = $("#stars");
    if (!host) return;
    for (let i = 0; i < 80; i++) {
      const s = document.createElement("div");
      s.className = "star";
      const sz = 2 + Math.floor(Math.random() * 2);
      s.style.width = s.style.height = sz + "px";
      s.style.left = Math.random() * 100 + "%";
      s.style.top = Math.random() * 78 + "%";
      s.style.animationDuration = (2 + Math.random() * 3).toFixed(1) + "s";
      s.style.animationDelay = (-Math.random() * 5).toFixed(1) + "s";
      host.appendChild(s);
    }
  })();

  // ---- VS Code editor mock stripes -------------------------------------
  (function editorMock() {
    const host = $("#editorMock");
    if (!host) return;
    const cols = ["#ffa63d", "#3f83e6", "#49c07c", "#a9b0dc", "#8b6fe0", "#e0556b"];
    let html = '<div class="cap mono">Main.dt</div>';
    for (let i = 0; i < 8; i++) {
      const w = 30 + Math.random() * 55;
      html += `<div class="row" style="background:var(--panel);padding:2px 10px">
        <span style="display:inline-block;height:6px;width:${w}%;background:${cols[i % cols.length]};border-radius:2px"></span></div>`;
    }
    host.innerHTML = html;
  })();

  // ---- playground HUD (coin x12 + heart x3) ----------------------------
  (function pgHud() {
    const host = $("#pgHud");
    if (!host) return;
    host.innerHTML =
      `<img class="pixel" src="assets/coin.png" alt=""><span class="hud-count">x12</span>` +
      `<img class="pixel" src="assets/t44.png" alt="" style="margin-left:8px"><span class="hud-count">x3</span>`;
  })();

  // ---- day/night cycle --------------------------------------------------
  const sky = $("#sky"), stars = $("#stars"), sun = $("#sun"), moon = $("#moon");
  const clamp = (v, a, b) => Math.max(a, Math.min(b, v));
  const lerp = (a, b, t) => a + (b - a) * t;
  const NIGHT = [[6, 10, 32], [13, 20, 64], [26, 33, 90]];
  const DAY = [[111, 192, 255], [169, 222, 255], [216, 240, 255]];
  const DUSK = [[40, 52, 116], [255, 150, 90], [255, 205, 150]];

  function skyColors(e) {
    const dW = clamp((e - 0.05) / 0.35, 0, 1);
    const nW = clamp((-e - 0.05) / 0.35, 0, 1);
    const kW = clamp(1 - dW - nW, 0, 1); // dusk = the rest
    const mix = (i) => {
      const out = [0, 0, 0];
      for (let c = 0; c < 3; c++)
        out[c] = Math.round(DAY[i][c] * dW + NIGHT[i][c] * nW + DUSK[i][c] * kW);
      return `rgb(${out[0]},${out[1]},${out[2]})`;
    };
    return { top: mix(0), mid: mix(1), bot: mix(2), nW };
  }

  let _elong = 0.4; // moon lags sun, slowly rotating
  function renderSky(phase) {
    const ha = phase * Math.PI * 2;
    const e = Math.cos(ha);
    const { top, mid, bot, nW } = skyColors(e);
    if (sky) sky.style.background = `linear-gradient(180deg, ${top}, ${mid} 48%, ${bot})`;
    const hW = clamp(e, 0, 1);
    if (stars) stars.style.opacity = String(clamp(nW + hW * 0.35, 0, 1));

    const W = window.innerWidth;
    const H = $("#top") ? $("#top").offsetHeight : window.innerHeight;
    const cx = W / 2, cy = H - 132;
    const rx = W * 0.42, ry = Math.min(H * 0.52, 234);

    const sx = cx + Math.sin(ha) * rx;
    const sy = cy - Math.cos(ha) * ry;
    if (sun) {
      sun.style.left = sx + "px"; sun.style.top = sy + "px";
      const up = -Math.cos(ha); // elevation of sun apex
      sun.style.opacity = String(clamp((e + 0.08) / 0.16, 0, 1));
    }
    // moon: angle lags by _elong of a full turn
    const mha = ha - _elong * Math.PI * 2;
    const mx = cx + Math.sin(mha) * rx;
    const my = cy - Math.cos(mha) * ry;
    const me = Math.cos(mha);
    if (moon) {
      moon.style.left = mx + "px"; moon.style.top = my + "px";
      moon.style.opacity = String(clamp((me + 0.08) / 0.16, 0, 1) * (0.32 + nW * 0.9));
    }
    _elong += 0.00002; // very slow rotation of elongation
  }

  const PERIOD = 40000;
  let phase = 0.32; // start mid-morning
  let paused = false, last = performance.now();
  function tick(now) {
    if (!paused) {
      phase = (phase + (now - last) / PERIOD) % 1;
    }
    last = now;
    renderSky(phase);
    if (!REDUCE) requestAnimationFrame(tick);
  }
  if (REDUCE) {
    phase = 0.05; renderSky(phase);
  } else {
    requestAnimationFrame(tick);
  }

  // pause control
  const pauseCtl = $("#pauseCtl");
  if (pauseCtl) {
    if (REDUCE) pauseCtl.style.display = "none";
    pauseCtl.addEventListener("click", () => {
      paused = !paused;
      pauseCtl.textContent = paused ? "▶ PLAY" : "❚❚ PAUSE";
    });
  }

  // ---- parallax + scroll-progress slime --------------------------------
  const titleCluster = $("#titleCluster");
  const ground = $("#ground");
  const progressDot = $("#progressDot");
  const clouds = document.querySelectorAll(".cloud");
  let scrollQueued = false;
  function onScroll() {
    if (scrollQueued) return;
    scrollQueued = true;
    requestAnimationFrame(() => {
      scrollQueued = false;
      const y = window.scrollY;
      if (!REDUCE) {
        if (titleCluster) titleCluster.style.transform = `translateY(${y * 0.16}px)`;
        if (ground) ground.style.transform = `translateY(${y * -0.05}px)`;
        if (stars) stars.style.transform = `translateY(${y * 0.12}px)`;
        clouds.forEach((c) => { c.style.marginTop = (y * 0.25) + "px"; });
      }
      const docH = document.documentElement.scrollHeight - window.innerHeight;
      const ratio = docH > 0 ? clamp(y / docH, 0, 1) : 0;
      if (progressDot) progressDot.style.top = (6 + ratio * 86) + "%";
    });
  }
  window.addEventListener("scroll", onScroll, { passive: true });
  onScroll();

  // ---- slime eyes track cursor -----------------------------------------
  const slime = $("#slime");
  const root = document.documentElement;
  if (!REDUCE) {
    window.addEventListener("mousemove", (ev) => {
      if (!slime) return;
      const r = slime.getBoundingClientRect();
      const cx = r.left + r.width / 2, cy = r.top + r.height / 2;
      const lx = clamp((ev.clientX - cx) / 40, -2.5, 2.5);
      const ly = clamp((ev.clientY - cy) / 40, -2.5, 2.5);
      root.style.setProperty("--look-x", lx.toFixed(2) + "px");
      root.style.setProperty("--look-y", ly.toFixed(2) + "px");
    }, { passive: true });
  }

  // ---- click slime: jump, blush, reward --------------------------------
  const heartLayer = $("#heartLayer");
  function spawnReward(x, y) {
    if (!heartLayer) return;
    const el = document.createElement("div");
    el.className = "reward";
    el.style.left = x + "px"; el.style.top = y + "px";
    el.innerHTML = `<span class="plus">+1</span> <img class="pixel" src="assets/t44.png" alt="">`;
    heartLayer.appendChild(el);
    setTimeout(() => el.remove(), 900);
  }
  if (slime) {
    slime.addEventListener("click", (ev) => {
      const body = slime.querySelector(".slime-body");
      const cheeks = slime.querySelectorAll(".slime-cheek");
      if (!REDUCE && body && body.animate) {
        body.animate(
          [
            { transform: "translateY(0) scale(1,1)" },
            { transform: "translateY(-24px) scale(1.24,.78)", offset: 0.4 },
            { transform: "translateY(0) scale(1,1)" },
          ],
          { duration: 520, easing: "cubic-bezier(.34,.02,.36,1)" }
        );
      }
      cheeks.forEach((c) => {
        c.style.opacity = "1";
        setTimeout(() => (c.style.opacity = "0"), 950);
      });
      spawnReward(ev.clientX, ev.clientY);
    });
  }

  // ---- install COPY button ---------------------------------------------
  const copyBtn = $("#copyBtn");
  if (copyBtn) {
    copyBtn.addEventListener("click", async () => {
      const text = ($("#installCmd") && $("#installCmd").textContent.trim()) || "npm i -D devtype";
      let ok = false;
      try {
        if (navigator.clipboard && navigator.clipboard.writeText) {
          await navigator.clipboard.writeText(text); ok = true;
        }
      } catch (_) { /* fall through */ }
      if (!ok) {
        const ta = document.createElement("textarea");
        ta.value = text; ta.style.position = "fixed"; ta.style.opacity = "0";
        document.body.appendChild(ta); ta.select();
        try { ok = document.execCommand("copy"); } catch (_) {}
        ta.remove();
      }
      const prev = copyBtn.textContent;
      copyBtn.textContent = ok ? "COPIED!" : "PRESS ⌘C";
      setTimeout(() => (copyBtn.textContent = prev), 1400);
    });
  }

  // ---- global click rewards (heart layer) ------------------------------
  document.addEventListener("click", (ev) => {
    // avoid double reward when the slime itself was clicked
    if (slime && slime.contains(ev.target)) return;
    if (ev.target.closest("a,button,input,textarea")) return;
    if (Math.random() < 0.5) spawnReward(ev.clientX, ev.clientY);
  });

  // ---- 404 screen toggle ------------------------------------------------
  const screen404 = $("#screen404");
  const show404 = $("#show404"), back404 = $("#back404");
  function set404(on) {
    if (!screen404) return;
    screen404.classList.toggle("on", on);
    document.body.style.overflow = on ? "hidden" : "";
  }
  if (show404) show404.addEventListener("click", (e) => { e.preventDefault(); set404(true); });
  if (back404) back404.addEventListener("click", () => set404(false));
  document.addEventListener("keydown", (e) => { if (e.key === "Escape") set404(false); });
})();
