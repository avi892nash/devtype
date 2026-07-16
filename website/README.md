# DevType landing site

A fully standalone static site — no build step, no framework, no npm
dependencies. The only external resource is the Google Fonts stylesheet linked
in `index.html`.

## Open locally

From the repo root:

```console
$ python3 -m http.server 8731 --directory website
```

then visit <http://localhost:8731/index.html>.

(Serving over HTTP rather than `file://` is recommended so the relative asset
paths and the `../docs/` links resolve, and so `navigator.clipboard` is
available for the install-pill COPY button.)

## Files

```
website/
├─ index.html      # structure + the real code-showcase source/output
├─ site.css        # all styling, keyframes, responsive + reduced-motion rules
├─ site.js         # day/night cycle, terrain, slime, parallax, 404, rewards
├─ assets/         # pixel-art PNGs (Kenney CC0 tiles + generated sun/moon)
└─ README.md
```

## Pixel art credits & regeneration

The terrain, decoration, HUD and playground-scene tiles are from the Kenney
**Pixel Platformer** pack, released under **CC0** — no attribution required, but
credited anyway in the site footer and here. See
`assets/KENNEY-LICENSE.txt`. Kenney: <https://kenney.nl>.

Kenney-sourced assets: `g_m.png`, `d_m.png`, `p124.png`, `p125.png`,
`p128.png`, `t28.png`, `t29.png`, `t44.png`, `coin.png`, `scene_a.png`
(the last is Kenney's `SampleA.png`).

The remaining sky sprites `sun.png` / `moon.png` are original art (the Kenney
pack was checked tile-by-tile, including `Tiles/Backgrounds/` — it contains sky
fills, cloud/tree/hill silhouettes and ground fills, but no sun or moon
sprite), produced by
`scripts/gen-pixel-assets.mjs` (Node built-ins only — `node:zlib` for the PNG
encoder, zero npm deps). It skips the Kenney-owned files, so re-running only
regenerates the sun and moon:

```console
$ node scripts/gen-pixel-assets.mjs
```

## Notes

- Honours `prefers-reduced-motion: reduce` — the sky is frozen at a static
  phase, rAF loops are skipped, and the pause control is hidden.
- GitHub links point at `#` (placeholder — repo not yet public). Docs links go
  into `../docs/`.
- The code showcase shows real DevType source and the real emitted JS from
  `devtype build` (verified against the actual compiler).
