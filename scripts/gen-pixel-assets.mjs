// gen-pixel-assets.mjs — generates original pixel-art PNG assets for the DevType
// landing site. Zero npm dependencies: uses only Node built-ins (node:zlib for
// DEFLATE, node:fs). Every asset is authored on a small logical grid and
// nearest-neighbour upscaled by an integer factor, guaranteeing hard pixel
// edges. Palette matches the site's CSS custom properties.
//
//   node scripts/gen-pixel-assets.mjs
//
// Writes PNGs into website/assets/.
//
// NOTE (asset provenance): the terrain, deco, HUD and playground-scene assets
// are now sourced from the Kenney "Pixel Platformer" pack (CC0) rather than
// generated here — specifically g_m.png, d_m.png, p124/p125/p128.png,
// t28/t29.png, t44.png, coin.png and scene_a.png (see website/assets/
// KENNEY-LICENSE.txt). This script remains the source of truth for the
// sun.png and moon.png sky sprites (the Kenney pack has no sun/moon tile) plus
// any UI shapes; regenerating will overwrite ONLY those. Do not re-run it to
// recreate the Kenney-sourced files above — they intentionally use the real
// 18x18 pixel tiles.

import { deflateSync } from "node:zlib";
import { mkdirSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const OUT = join(dirname(fileURLToPath(import.meta.url)), "..", "website", "assets");
mkdirSync(OUT, { recursive: true });

// ---- palette (matches site.css :root) --------------------------------------
const P = {
  clear:      [0, 0, 0, 0],
  slime:      [0x3f, 0x83, 0xe6, 255],
  slimeLo:    [0x2a, 0x5f, 0xc0, 255],
  slimeOut:   [0x17, 0x1a, 0x52, 255],
  slimeHi:    [0xc7, 0xe4, 0xff, 255],
  accent:     [0xff, 0xa6, 0x3d, 255],
  accentD:    [0xc9, 0x76, 0x1c, 255],
  accentHi:   [0xff, 0xd8, 0x8a, 255],
  grass:      [0x2f, 0x9a, 0x5f, 255],
  grassHi:    [0x49, 0xc0, 0x7c, 255],
  grassLo:    [0x1b, 0x6b, 0x41, 255],
  dirt:       [0x7d, 0x57, 0x29, 255],
  dirtLo:     [0x5a, 0x3d, 0x1c, 255],
  dirtHi:     [0x96, 0x6c, 0x39, 255],
  stone:      [0xec, 0xe3, 0xc9, 255],
  stoneHi:    [0xff, 0xf8, 0xe6, 255],
  star:       [0xe2, 0xe8, 0xff, 255],
  moon:       [0xdf, 0xe6, 0xff, 255],
  moonLo:     [0xa9, 0xb0, 0xdc, 255],
  heart:      [0xe0, 0x55, 0x6b, 255],
  heartHi:    [0xff, 0x7a, 0x95, 255],
  leaf:       [0x49, 0xc0, 0x7c, 255],
  leafLo:     [0x1b, 0x6b, 0x41, 255],
  flower:     [0xff, 0x7a, 0x95, 255],
  flower2:    [0x8b, 0x6f, 0xe0, 255],
  fire:       [0xff, 0xd8, 0x8a, 255],
  fireHi:     [0xff, 0xf8, 0xe6, 255],
  fireLo:     [0xff, 0xa6, 0x3d, 255],
  wood:       [0x6b, 0x4a, 0x24, 255],
  skyTop:     [0x0a, 0x0e, 0x2c, 255],
  skyMid:     [0x0d, 0x14, 0x40, 255],
  skyBot:     [0x20, 0x27, 0x6a, 255],
};

// ---- tiny pixel canvas ------------------------------------------------------
class Grid {
  constructor(w, h) { this.w = w; this.h = h; this.d = new Uint8Array(w * h * 4); }
  set(x, y, c) {
    if (x < 0 || y < 0 || x >= this.w || y >= this.h || !c) return;
    const i = (y * this.w + x) * 4;
    this.d[i] = c[0]; this.d[i + 1] = c[1]; this.d[i + 2] = c[2]; this.d[i + 3] = c[3];
  }
  rect(x, y, w, h, c) { for (let j = 0; j < h; j++) for (let i = 0; i < w; i++) this.set(x + i, y + j, c); }
  // upscale by integer factor (nearest neighbour) -> new Grid
  scale(f) {
    const g = new Grid(this.w * f, this.h * f);
    for (let y = 0; y < this.h; y++) for (let x = 0; x < this.w; x++) {
      const i = (y * this.w + x) * 4;
      const c = [this.d[i], this.d[i + 1], this.d[i + 2], this.d[i + 3]];
      g.rect(x * f, y * f, f, f, c);
    }
    return g;
  }
}

// ---- PNG encoder (RGBA, no deps) -------------------------------------------
function crc32(buf) {
  let c = ~0;
  for (let i = 0; i < buf.length; i++) {
    c ^= buf[i];
    for (let k = 0; k < 8; k++) c = (c >>> 1) ^ (0xedb88320 & -(c & 1));
  }
  return (~c) >>> 0;
}
function chunk(type, data) {
  const len = Buffer.alloc(4); len.writeUInt32BE(data.length, 0);
  const t = Buffer.from(type, "ascii");
  const body = Buffer.concat([t, data]);
  const crc = Buffer.alloc(4); crc.writeUInt32BE(crc32(body), 0);
  return Buffer.concat([len, body, crc]);
}
function encodePNG(g) {
  const { w, h, d } = g;
  const raw = Buffer.alloc((w * 4 + 1) * h);
  for (let y = 0; y < h; y++) {
    raw[y * (w * 4 + 1)] = 0; // filter: none
    d.copy ? 0 : 0;
    Buffer.from(d.buffer, y * w * 4, w * 4).copy(raw, y * (w * 4 + 1) + 1);
  }
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(w, 0); ihdr.writeUInt32BE(h, 4);
  ihdr[8] = 8; ihdr[9] = 6; ihdr[10] = 0; ihdr[11] = 0; ihdr[12] = 0; // 8-bit RGBA
  const sig = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);
  return Buffer.concat([
    sig,
    chunk("IHDR", ihdr),
    chunk("IDAT", deflateSync(raw, { level: 9 })),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}
// These assets are now sourced from the Kenney "Pixel Platformer" pack (CC0);
// the generator keeps their code below for reference but must NOT overwrite the
// real tiles on disk. Only sun.png / moon.png are (re)generated by this script.
const KENNEY_OWNED = new Set([
  "g_m.png", "d_m.png", "coin.png", "t44.png",
  "p124.png", "p125.png", "p128.png", "t28.png", "t29.png", "scene_a.png",
]);
function save(name, grid, scale = 1) {
  if (KENNEY_OWNED.has(name)) {
    console.log(`  ${name}  (skipped — Kenney CC0 asset, not regenerated)`);
    return;
  }
  const g = scale > 1 ? grid.scale(scale) : grid;
  writeFileSync(join(OUT, name), encodePNG(g));
  console.log(`  ${name}  ${g.w}x${g.h}`);
}

// disc helper: filled circle on logical grid
function disc(g, cx, cy, r, c) {
  for (let y = -r; y <= r; y++) for (let x = -r; x <= r; x++)
    if (x * x + y * y <= r * r) g.set(cx + x, cy + y, c);
}
function ring(g, cx, cy, r, c) {
  for (let y = -r; y <= r; y++) for (let x = -r; x <= r; x++) {
    const dd = x * x + y * y;
    if (dd <= r * r && dd > (r - 1) * (r - 1)) g.set(cx + x, cy + y, c);
  }
}

// ============================================================================
// SUN & MOON — drawn in the Kenney "Pixel Platformer" house style so they sit
// naturally next to the pack's coin/heart tiles: tile-scale logical grid,
// chunky 1px outline in Kenney's actual outline color (#434a5f — measured
// from the pack's tiles), flat body + hard offset-crescent shade, no gradients.
// ============================================================================
const K = {
  out:   [0x43, 0x4a, 0x5f, 255], // Kenney outline navy
  sunB:  [0xf2, 0xb1, 0x34, 255], // coin-family gold body
  sunD:  [0xc9, 0x76, 0x1c, 255], // gold shade
  sunH:  [0xff, 0xe9, 0xb0, 255], // pale highlight
  moonB: [0xc7, 0xd3, 0xee, 255], // pale blue-grey body
  moonD: [0xa9, 0xb0, 0xdc, 255], // shade
  moonC: [0x8a, 0x93, 0xc2, 255], // craters
};

// SUN — 19x19 logical (rendered 1:1; CSS upscales with image-rendering:pixelated)
{
  const g = new Grid(19, 19), cx = 9, cy = 9;
  // 8 stubby rays (gold), poking 2px past the outline
  for (const [nx, ny] of [[0,-1],[0,1],[-1,0],[1,0]])
    for (const s of [8, 9]) g.set(cx + nx * s, cy + ny * s, P.accent);
  for (const [sx, sy] of [[1,1],[1,-1],[-1,1],[-1,-1]])
    for (const s of [6, 7]) g.set(cx + sx * s, cy + sy * s, P.accent);
  // outlined disc with a hard shade crescent (lower-right) + highlight (upper-left)
  for (let y = 0; y < 19; y++) for (let x = 0; x < 19; x++) {
    const d2 = (x - cx) ** 2 + (y - cy) ** 2;
    if (d2 > 49) continue;                    // outside outline circle r7
    if (d2 > 36) { g.set(x, y, K.out); continue; } // outline ring
    const b2 = (x - (cx - 1)) ** 2 + (y - (cy - 1)) ** 2; // body circle shifted up-left
    if (b2 > 36) { g.set(x, y, K.sunD); continue; }       // shade crescent
    const h2 = (x - (cx - 2)) ** 2 + (y - (cy - 2)) ** 2;
    g.set(x, y, h2 <= 6 ? K.sunH : K.sunB);
  }
  save("sun.png", g, 1);
}

// MOON — 17x17 logical (rendered 1:1; CSS upscales pixelated)
{
  const g = new Grid(17, 17), cx = 8, cy = 8;
  for (let y = 0; y < 17; y++) for (let x = 0; x < 17; x++) {
    const d2 = (x - cx) ** 2 + (y - cy) ** 2;
    if (d2 > 49) continue;
    if (d2 > 36) { g.set(x, y, K.out); continue; }
    const b2 = (x - (cx - 1)) ** 2 + (y - (cy - 1)) ** 2;
    g.set(x, y, b2 > 36 ? K.moonD : K.moonB);
  }
  // craters (hard 1-2px pits)
  disc(g, cx + 2, cy + 2, 1, K.moonC);
  g.set(cx - 2, cy + 4, K.moonC);
  g.set(cx + 4, cy - 2, K.moonC);
  g.set(cx - 3, cy - 1, K.moonC);
  save("moon.png", g, 1);
}

// ============================================================================
// GRASS-TOP TILE — 46px  (logical 23x23, scale 2)
// ============================================================================
function grassTile() {
  const g = new Grid(23, 23);
  // dirt body
  g.rect(0, 0, 23, 23, P.dirt);
  // dirt speckle
  const spk = [[3,14],[9,17],[15,13],[18,19],[6,20],[13,20],[20,15],[2,19]];
  for (const [x, y] of spk) g.set(x, y, P.dirtLo);
  for (const [x, y] of [[5,12],[11,15],[17,16]]) g.set(x, y, P.dirtHi);
  // grass cap
  g.rect(0, 0, 23, 6, P.grass);
  g.rect(0, 0, 23, 2, P.grassHi);
  // grass/dirt ragged boundary blades
  const blades = [0,3,6,9,12,15,18,21];
  for (const x of blades) { g.set(x, 6, P.grass); g.set(x, 7, P.grass); }
  for (const x of [2,8,14,20]) g.set(x, 8, P.grassLo);
  // dark bottom edge for tiling seam
  g.rect(0, 22, 23, 1, P.dirtLo);
  return g;
}
save("g_m.png", grassTile(), 2);

// ============================================================================
// DIRT TILE — 46px  (logical 23x23, scale 2)
// ============================================================================
function dirtTile() {
  const g = new Grid(23, 23);
  g.rect(0, 0, 23, 23, P.dirt);
  const spk = [[3,3],[9,6],[15,2],[18,8],[6,10],[13,11],[20,5],[2,14],[10,16],[17,18],[5,19],[21,20]];
  for (const [x, y] of spk) g.set(x, y, P.dirtLo);
  for (const [x, y] of [[7,4],[14,7],[19,13],[4,17],[12,20]]) g.set(x, y, P.dirtHi);
  // small pebbles
  g.rect(8, 13, 2, 2, P.dirtLo);
  g.rect(15, 15, 2, 1, P.dirtHi);
  g.rect(0, 22, 23, 1, P.dirtLo);
  return g;
}
save("d_m.png", dirtTile(), 2);

// ============================================================================
// COIN — 24px  (logical 12x12, scale 2)
// ============================================================================
{
  const g = new Grid(12, 12), cx = 6, cy = 6;
  disc(g, cx, cy, 5, P.accentD);
  disc(g, cx, cy, 4, P.accent);
  disc(g, cx, cy, 3, P.accentHi);
  // engraved "D"
  g.rect(4, 3, 1, 6, P.accentD);
  g.rect(5, 3, 2, 1, P.accentD);
  g.rect(5, 8, 2, 1, P.accentD);
  g.rect(7, 4, 1, 4, P.accentD);
  // shine
  g.set(4, 3, P.stoneHi); g.set(3, 4, P.stoneHi);
  save("coin.png", g, 2);
}

// ============================================================================
// HEART (t44) — 24px  (logical 12x12, scale 2)
// ============================================================================
{
  const g = new Grid(12, 12);
  const rows = [
    "..XX..XX..",
    ".XHHXXHHX.",
    "XHHHHHHHHX",
    "XHHHHHHHHX",
    "XHHHHHHHHX",
    ".XHHHHHHX.",
    "..XHHHHX..",
    "...XHHX...",
    "....XX....",
  ];
  const map = { X: P.slimeOut, H: P.heart };
  rows.forEach((r, y) => [...r].forEach((ch, x) => {
    if (map[ch]) g.set(x + 1, y + 1, map[ch]);
  }));
  // highlight
  g.set(3, 3, P.heartHi); g.set(4, 3, P.heartHi); g.set(3, 4, P.heartHi);
  save("t44.png", g, 2);
}

// ============================================================================
// PLANTS — p124 (sprout), p125 (flower), p128 (fern) — 34px (logical 17x17 x2)
// ============================================================================
function plantBase(g) { /* transparent; drawn per plant */ }
// p124 — little grass sprout
{
  const g = new Grid(17, 17);
  const s = 16;
  // stems
  g.rect(8, 9, 1, s - 9, P.leafLo);
  for (const [x, y, c] of [
    [8,4,P.leaf],[7,5,P.leaf],[6,6,P.leaf],[9,5,P.leaf],[10,6,P.leaf],
    [8,3,P.grassHi],[5,7,P.leafLo],[11,7,P.leafLo],[8,8,P.leaf],
    [7,7,P.leaf],[9,7,P.leaf],
  ]) g.set(x, y, c);
  g.rect(6, 15, 5, 1, P.leafLo);
  save("p124.png", g, 2);
}
// p125 — flower on a stem
{
  const g = new Grid(17, 17);
  g.rect(8, 8, 1, 8, P.leafLo);
  g.set(6, 11, P.leaf); g.set(7, 11, P.leaf);
  g.set(10, 12, P.leaf); g.set(9, 12, P.leaf);
  // petals
  disc(g, 8, 5, 3, P.flower);
  g.set(8, 5, P.accentHi); // center
  g.set(8, 2, P.flower2); g.set(5, 5, P.flower2); g.set(11, 5, P.flower2); g.set(8, 8, P.flower2);
  save("p125.png", g, 2);
}
// p128 — fern / tall grass tuft
{
  const g = new Grid(17, 17);
  const blades = [[4,16,4,7],[8,16,8,3],[12,16,12,8],[6,16,6,10],[10,16,10,6]];
  for (const [x0,y0,x1,y1] of blades) {
    const steps = y0 - y1;
    for (let i = 0; i <= steps; i++) {
      const t = i / steps;
      const x = Math.round(x0 + (x1 - x0) * t);
      const y = y0 - i;
      g.set(x, y, i > steps * 0.6 ? P.grassHi : P.leaf);
    }
  }
  g.rect(3, 16, 11, 1, P.leafLo);
  save("p128.png", g, 2);
}

// ============================================================================
// TORCHES — t28 (post torch), t29 (wall torch) — 34px (logical 17x17 x2)
// ============================================================================
function drawFlame(g, cx, topY) {
  disc(g, cx, topY + 3, 3, P.fireLo);
  disc(g, cx, topY + 2, 2, P.fire);
  g.set(cx, topY, P.fireHi); g.set(cx, topY + 1, P.fireHi);
  g.set(cx - 1, topY + 2, P.fireHi);
}
{ // t28 upright post torch
  const g = new Grid(17, 17);
  g.rect(7, 7, 3, 10, P.wood);
  g.rect(7, 7, 1, 10, P.dirtLo);
  g.rect(6, 6, 5, 2, P.slimeOut); // holder band
  drawFlame(g, 8, 1);
  save("t28.png", g, 2);
}
{ // t29 shorter/bracket torch
  const g = new Grid(17, 17);
  g.rect(7, 9, 3, 8, P.wood);
  g.rect(9, 9, 1, 8, P.dirtLo);
  g.rect(6, 8, 5, 2, P.accentD);
  drawFlame(g, 8, 3);
  save("t29.png", g, 2);
}

// ============================================================================
// SCENE_A — wide baked level, composited from sky + stepped terrain + props
//   logical 320x120, scale 2 -> 640x240
// ============================================================================
{
  const g = new Grid(320, 120);
  // sky gradient (vertical lerp skyMid->skyBot, playful daytime-ish light band)
  for (let y = 0; y < 120; y++) {
    const t = y / 119;
    const c = [
      Math.round(0x6f + (0x8f - 0x6f) * t),
      Math.round(0xb0 + (0xd0 - 0xb0) * t),
      0xff, 255,
    ];
    g.rect(0, y, 320, 1, c);
  }
  // a couple of soft clouds
  for (const [cx, cy] of [[60, 22], [200, 34], [270, 18]]) {
    for (const [dx, dy, r] of [[0,0,6],[7,1,5],[-7,1,5],[3,-3,4]])
      disc(g, cx + dx, cy + dy, r, [0xff, 0xff, 0xff, 40]);
  }
  // sun
  disc(g, 40, 24, 8, P.accent); disc(g, 40, 24, 5, P.accentHi);

  // stepped terrain heightmap (in logical px from bottom)
  const cols = 320;
  const heights = new Array(cols);
  let base = 40;
  for (let x = 0; x < cols; x++) {
    if (x % 24 === 0) base = 34 + ((x * 7) % 5) * 4; // step every 24px
    heights[x] = base;
  }
  const TILE = 16;
  for (let x = 0; x < cols; x++) {
    const h = heights[x];
    const topY = 120 - h;
    // grass cap 6px
    for (let y = topY; y < 120; y++) {
      let c;
      if (y < topY + 2) c = P.grassHi;
      else if (y < topY + 6) c = P.grass;
      else c = ((x + y) % 7 === 0) ? P.dirtLo : ((x * y) % 11 === 0 ? P.dirtHi : P.dirt);
      g.set(x, y, c);
    }
    // vertical tile seams
    if (x % TILE === 0) for (let y = topY + 6; y < 120; y++) g.set(x, y, P.dirtLo);
  }

  // props sitting on the surface: torch, plants, coin, sign
  const place = (drawer, gx) => {
    const topY = 120 - heights[gx];
    drawer(gx, topY);
  };
  // torch at x=70
  place((gx, topY) => {
    g.rect(gx, topY - 10, 3, 10, P.wood);
    g.rect(gx - 1, topY - 12, 5, 2, P.slimeOut);
    disc(g, gx + 1, topY - 15, 3, P.fireLo);
    disc(g, gx + 1, topY - 16, 2, P.fire);
    g.set(gx + 1, topY - 18, P.fireHi);
  }, 70);
  // fern cluster at 110
  place((gx, topY) => {
    for (const dx of [-3, 0, 3, 6]) for (let i = 0; i < 5; i++)
      g.set(gx + dx + (i % 2), topY - i, i > 2 ? P.grassHi : P.leaf);
  }, 110);
  // flower at 150
  place((gx, topY) => {
    g.rect(gx, topY - 7, 1, 7, P.leafLo);
    disc(gx !== undefined ? g : g, gx, topY - 9, 2, P.flower);
    g.set(gx, topY - 9, P.accentHi);
  }, 150);
  // floating coin at 190
  {
    const topY = 120 - heights[190];
    disc(g, 190, topY - 20, 4, P.accentD);
    disc(g, 190, topY - 20, 3, P.accent);
    disc(g, 190, topY - 20, 1, P.accentHi);
  }
  // second torch at 250
  place((gx, topY) => {
    g.rect(gx, topY - 10, 3, 10, P.wood);
    g.rect(gx - 1, topY - 12, 5, 2, P.accentD);
    disc(g, gx + 1, topY - 15, 3, P.fireLo);
    disc(g, gx + 1, topY - 16, 2, P.fire);
    g.set(gx + 1, topY - 18, P.fireHi);
  }, 250);
  // sprout at 290
  place((gx, topY) => {
    g.rect(gx, topY - 5, 1, 5, P.leafLo);
    for (const [dx, dy] of [[0,-6],[-1,-5],[1,-5],[-2,-4],[2,-4]]) g.set(gx + dx, topY + dy, P.leaf);
  }, 290);

  save("scene_a.png", g, 2);
}

console.log("done -> website/assets/");
