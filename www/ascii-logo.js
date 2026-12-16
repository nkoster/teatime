/**
 * Teatime Smooth Animating ASCII Logo Engine
 * Geometry sampled directly from .stuff/teatime-animated.webp (frames 0 & 1).
 * Renders at 60fps on DPR-scaled canvas with:
 *   - Sculptural rim & dome shading + smooth flowing ASCII glyph waves
 *   - Phosphor-green `>_` prompt with smooth CRT blink & afterglow decay
 *   - Rising procedural ASCII steam from the teapot spout & lid
 *   - Interactive cursor luminance field + click ripple shockwave
 *   - Full theme reactivity (Juniper, Obsidian, Ember, Porcelain)
 */
(function () {
  "use strict";

  // 82 cols x 38 rows sampled directly from .stuff/teatime-animated.webp
  // '#' = teapot body/handle/lid/spout, '>' = static prompt chevron, '_' = blinking cursor bar
  const MASK_ROWS = [
    "                                                                                  ",
    "                                                                                  ",
    "                                                                                  ",
    "                                                                                  ",
    "                                                                                  ",
    "                                                                                  ",
    "                                      #######                                     ",
    "                                     #########                                    ",
    "                                    ###########                                   ",
    "                                    ###########                                   ",
    "                                     #########                                    ",
    "                                ####################                              ",
    "                            ############################                          ",
    "                         #################################                        ",
    "                        ###################################                       ",
    "        #########       ###################################              #######  ",
    "     ###############    ###################################           ############",
    "   ##########################################################        ##########   ",
    "  #########  ##################################################     #########     ",
    " #######        ################################################   #########      ",
    "#######          ###########################################################      ",
    "######          ##########>################################################       ",
    "######         ###########>>>>>############################################       ",
    "######         #############>>>>>>########################################        ",
    "#######       #################>>>>#######################################        ",
    " #######      ###############>>>>>>######################################         ",
    "  #######     ############>>>>>>#########################################         ",
    "   ########   ###########>>>>########___________########################          ",
    "    #################################___________#######################           ",
    "     #################################################################            ",
    "       #############################################################              ",
    "         ########################################################                 ",
    "             ##################################################                   ",
    "                   ###########################################                    ",
    "                    ########################################                      ",
    "                      #####################################                       ",
    "                       ###################################                        ",
    "                        ################################                          ",
  ];

  const ROWS = MASK_ROWS.length;
  const COLS = MASK_ROWS[0].length;
  const BODY_RAMP = " .:-=+*#%@";
  const RIM_RAMP = "+*#%@WM#";
  const STEAM_RAMP = " .',:~()sS";
  const PROMPT_CHEVRON_CHARS = [">", ">", ">", "»", ">"];
  const PROMPT_CURSOR_CHARS = ["_", "━", "▬", "_"];
  const GLITCH_CHARS = ".:-=+*#%@>/\\|_~^";

  const THEMES = {
    juniper: {
      isLight: false,
      bodyLow: [34, 62, 56],
      bodyMid: [76, 134, 114],
      bodyHigh: [160, 228, 198],
      rim: [196, 245, 222],
      prompt: [46, 242, 92],
      promptCore: [176, 255, 194],
      promptGlow: "rgba(46, 242, 92, 0.72)",
      steam: [160, 228, 198],
      pointerTint: [226, 183, 121],
    },
    obsidian: {
      isLight: false,
      bodyLow: [38, 46, 62],
      bodyMid: [88, 124, 178],
      bodyHigh: [168, 206, 255],
      rim: [210, 232, 255],
      prompt: [46, 242, 92],
      promptCore: [186, 255, 204],
      promptGlow: "rgba(46, 242, 92, 0.7)",
      steam: [145, 188, 248],
      pointerTint: [91, 155, 248],
    },
    ember: {
      isLight: false,
      bodyLow: [64, 46, 40],
      bodyMid: [158, 112, 84],
      bodyHigh: [246, 186, 137],
      rim: [255, 224, 192],
      prompt: [94, 242, 112],
      promptCore: [204, 255, 196],
      promptGlow: "rgba(94, 242, 112, 0.68)",
      steam: [246, 186, 137],
      pointerTint: [244, 135, 117],
    },
    porcelain: {
      isLight: true,
      bodyLow: [120, 148, 136],
      bodyMid: [45, 92, 76],
      bodyHigh: [19, 48, 39],
      rim: [12, 34, 27],
      prompt: [16, 168, 62],
      promptCore: [12, 128, 46],
      promptGlow: "rgba(22, 184, 72, 0.48)",
      steam: [56, 110, 92],
      pointerTint: [35, 100, 82],
    },
  };

  function clamp(v, lo, hi) {
    return v < lo ? lo : v > hi ? hi : v;
  }

  function lerp(a, b, t) {
    return a + (b - a) * t;
  }

  function mixRgb(c1, c2, t) {
    const k = clamp(t, 0, 1);
    return [
      Math.round(lerp(c1[0], c2[0], k)),
      Math.round(lerp(c1[1], c2[1], k)),
      Math.round(lerp(c1[2], c2[2], k)),
    ];
  }

  // Precompute grid cell metadata once from MASK_ROWS
  function buildGeometry() {
    const kind = new Uint8Array(ROWS * COLS); // 0=empty, 1=body, 2='>', 3='_'
    const edgeDist = new Float32Array(ROWS * COLS);
    const promptDist = new Float32Array(ROWS * COLS);
    const cursorDist = new Float32Array(ROWS * COLS);
    const domeShade = new Float32Array(ROWS * COLS);

    const INF = 9999;
    edgeDist.fill(INF);
    promptDist.fill(INF);
    cursorDist.fill(INF);

    const edgeQueue = [];
    const promptQueue = [];
    const cursorQueue = [];

    for (let r = 0; r < ROWS; r++) {
      const rowStr = MASK_ROWS[r];
      for (let c = 0; c < COLS; c++) {
        const ch = rowStr[c];
        const idx = r * COLS + c;
        if (ch === "#") kind[idx] = 1;
        else if (ch === ">") kind[idx] = 2;
        else if (ch === "_") kind[idx] = 3;
        else kind[idx] = 0;

        if (kind[idx] === 0) {
          edgeDist[idx] = 0;
          edgeQueue.push(idx);
        }
        if (kind[idx] === 2 || kind[idx] === 3) {
          promptDist[idx] = 0;
          promptQueue.push(idx);
        }
        if (kind[idx] === 3) {
          cursorDist[idx] = 0;
          cursorQueue.push(idx);
        }
      }
    }

    function runBfs(distArr, queue) {
      let head = 0;
      const dirs = [
        [-1, 0, 1.0],
        [1, 0, 1.0],
        [0, -1, 0.62],
        [0, 1, 0.62],
        [-1, -1, 1.18],
        [-1, 1, 1.18],
        [1, -1, 1.18],
        [1, 1, 1.18],
      ];
      while (head < queue.length) {
        const cur = queue[head++];
        const r = Math.floor(cur / COLS);
        const c = cur - r * COLS;
        const d0 = distArr[cur];
        for (let i = 0; i < dirs.length; i++) {
          const nr = r + dirs[i][0];
          const nc = c + dirs[i][1];
          if (nr < 0 || nr >= ROWS || nc < 0 || nc >= COLS) continue;
          const nidx = nr * COLS + nc;
          const nd = d0 + dirs[i][2];
          if (nd < distArr[nidx]) {
            distArr[nidx] = nd;
            queue.push(nidx);
          }
        }
      }
    }

    runBfs(edgeDist, edgeQueue);
    runBfs(promptDist, promptQueue);
    runBfs(cursorDist, cursorQueue);

    // Sculptural 3D lighting across the teapot (light from upper-left)
    const cx = 41.5;
    const cy = 22.5;
    for (let r = 0; r < ROWS; r++) {
      for (let c = 0; c < COLS; c++) {
        const idx = r * COLS + c;
        if (kind[idx] === 0) continue;
        const nx = (c - cx) / 28.0;
        const ny = (r - cy) / 14.5;
        // Directional upper-left specular + subtle lid ridge highlight
        const light = clamp(0.56 - nx * 0.24 - ny * 0.34, 0.08, 1.0);
        // Lid rim band (rows 11-16) gets a gentle sheen
        const lidBoost = r >= 11 && r <= 15 && c >= 22 && c <= 60 ? 0.16 : 0;
        // Knob (rows 6-10) highlight
        const knobBoost = r >= 6 && r <= 10 ? 0.22 : 0;
        // Slight darkening near the prompt center so green `>_` pops with dramatic contrast
        const pMask = clamp(1 - promptDist[idx] / 5.5, 0, 1) * 0.22;
        domeShade[idx] = clamp(light + lidBoost + knobBoost - pMask, 0.08, 1.0);
      }
    }

    return { kind, edgeDist, promptDist, cursorDist, domeShade };
  }

  class TeatimeAsciiLogo {
    constructor(canvas, options) {
      this.canvas = canvas;
      this.ctx = canvas.getContext("2d");
      this.geo = buildGeometry();
      this.themeName = (options && options.theme) || "obsidian";
      this.paused = false;
      this.inView = true;
      this.reducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
      this.startTime = performance.now();
      this.lastFrame = this.startTime;
      this.elapsed = 0;
      this.rafId = null;

      // Pointer state (in grid coordinates)
      this.pointer = { x: -100, y: -100, tx: -100, ty: -100, active: false, strength: 0 };
      // Click ripples: { x, y, born }
      this.ripples = [];

      // Layout metrics
      this.cellW = 9;
      this.cellH = 16;
      this.fontSize = 14;
      this.offsetX = 0;
      this.offsetY = 0;

      this.resize = this.resize.bind(this);
      this.loop = this.loop.bind(this);
      this.onPointerMove = this.onPointerMove.bind(this);
      this.onPointerLeave = this.onPointerLeave.bind(this);
      this.onClick = this.onClick.bind(this);

      this.bindEvents();
      this.resize();
      this.renderFrame(0);
      if (!this.reducedMotion) {
        this.start();
      }
    }

    setTheme(themeName) {
      if (THEMES[themeName]) {
        this.themeName = themeName;
        if (this.paused || this.reducedMotion) {
          this.renderFrame(this.elapsed);
        }
      }
    }

    setPaused(paused) {
      this.paused = paused;
      if (!paused) {
        this.reducedMotion = false;
        this.lastFrame = performance.now();
        this.start();
      } else {
        this.stop();
        this.renderFrame(this.elapsed);
      }
    }

    triggerWave() {
      this.ripples.push({ x: 41, y: 23, born: this.elapsed });
      if (this.paused) {
        this.renderFrame(this.elapsed);
      }
    }

    bindEvents() {
      window.addEventListener("resize", this.resize, { passive: true });
      this.canvas.addEventListener("pointermove", this.onPointerMove, { passive: true });
      this.canvas.addEventListener("pointerleave", this.onPointerLeave, { passive: true });
      this.canvas.addEventListener("click", this.onClick);

      if ("IntersectionObserver" in window) {
        this.observer = new IntersectionObserver(
          (entries) => {
            this.inView = entries[0] && entries[0].isIntersecting;
            if (this.inView && !this.paused && !this.reducedMotion) {
              this.lastFrame = performance.now();
              this.start();
            }
          },
          { threshold: 0.05 }
        );
        this.observer.observe(this.canvas);
      }
    }

    resize() {
      const parent = this.canvas.parentElement;
      if (!parent) return;
      const dpr = Math.min(window.devicePixelRatio || 1, 2);
      const availW = Math.max(280, parent.clientWidth - 20);
      // Keep hero stage compact enough so ASCII teapot + headline + curl box all fit cleanly above the fold
      const targetCellW = clamp(availW / (COLS + 2), 3.6, 6.7);
      const targetCellH = targetCellW * 1.52;
      this.cellW = targetCellW;
      this.cellH = targetCellH;
      this.fontSize = Math.max(7.0, Math.round(targetCellH * 0.92 * 10) / 10);

      const cssW = Math.ceil(COLS * this.cellW + 14);
      const cssH = Math.ceil(ROWS * this.cellH + 6);
      this.canvas.style.width = cssW + "px";
      this.canvas.style.height = cssH + "px";
      this.canvas.width = Math.ceil(cssW * dpr);
      this.canvas.height = Math.ceil(cssH * dpr);

      this.ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      this.offsetX = (cssW - COLS * this.cellW) * 0.5;
      this.offsetY = (cssH - ROWS * this.cellH) * 0.5;

      if (this.paused || this.reducedMotion) {
        this.renderFrame(this.elapsed);
      }
    }

    onPointerMove(e) {
      const rect = this.canvas.getBoundingClientRect();
      const x = (e.clientX - rect.left - this.offsetX) / this.cellW;
      const y = (e.clientY - rect.top - this.offsetY) / this.cellH;
      this.pointer.tx = x;
      this.pointer.ty = y;
      this.pointer.active = true;
    }

    onPointerLeave() {
      this.pointer.active = false;
    }

    onClick(e) {
      const rect = this.canvas.getBoundingClientRect();
      const x = (e.clientX - rect.left - this.offsetX) / this.cellW;
      const y = (e.clientY - rect.top - this.offsetY) / this.cellH;
      this.ripples.push({ x, y, born: this.elapsed });
      if (this.ripples.length > 4) this.ripples.shift();
    }

    start() {
      if (this.rafId !== null) return;
      this.lastFrame = performance.now();
      this.rafId = requestAnimationFrame(this.loop);
    }

    stop() {
      if (this.rafId !== null) {
        cancelAnimationFrame(this.rafId);
        this.rafId = null;
      }
    }

    loop(now) {
      this.rafId = null;
      if (this.paused || !this.inView) return;
      const dt = Math.min((now - this.lastFrame) / 1000, 0.05);
      this.lastFrame = now;
      this.elapsed += dt;

      // Smooth pointer tracking
      const p = this.pointer;
      if (p.active) {
        p.x = lerp(p.x < -50 ? p.tx : p.x, p.tx, 1 - Math.exp(-dt * 14));
        p.y = lerp(p.y < -50 ? p.ty : p.y, p.ty, 1 - Math.exp(-dt * 14));
        p.strength = lerp(p.strength, 1, 1 - Math.exp(-dt * 10));
      } else {
        p.strength = lerp(p.strength, 0, 1 - Math.exp(-dt * 5));
      }

      // Prune old ripples
      this.ripples = this.ripples.filter((rp) => this.elapsed - rp.born < 1.8);

      this.renderFrame(this.elapsed);
      this.rafId = requestAnimationFrame(this.loop);
    }

    // Smooth CRT phosphor blink envelope matching teatime-animated.webp's 500ms ON / 500ms OFF cadence
    getCursorEnvelope(t) {
      const phase = t % 1.0;
      if (phase < 0.04) {
        // Fast phosphor strike-on
        return phase / 0.04;
      }
      if (phase < 0.5) {
        // Crisp luminous hold with subtle 60Hz CRT shimmer
        return 0.96 + 0.04 * Math.sin(t * 28.0);
      }
      if (phase < 0.64) {
        // Smooth phosphor afterglow decay
        const k = (phase - 0.5) / 0.14;
        return Math.pow(1 - k, 2.4);
      }
      return 0.0;
    }

    renderFrame(t) {
      const ctx = this.ctx;
      const theme = THEMES[this.themeName] || THEMES.obsidian;
      const { kind, edgeDist, promptDist, cursorDist, domeShade } = this.geo;
      const w = this.canvas.width / Math.min(window.devicePixelRatio || 1, 2);
      const h = this.canvas.height / Math.min(window.devicePixelRatio || 1, 2);

      ctx.clearRect(0, 0, w, h);
      ctx.font = `600 ${this.fontSize}px "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace`;
      ctx.textBaseline = "middle";
      ctx.textAlign = "center";

      const cursorEnv = this.reducedMotion ? 1.0 : this.getCursorEnvelope(t);
      // Always visible on frame 0; brief subtle crispness wave over first 0.55s
      const settleWave = this.reducedMotion ? 1.0 : clamp(0.65 + (t / 0.55) * 0.35, 0.65, 1.0);

      const p = this.pointer;
      const ox = this.offsetX;
      const oy = this.offsetY;
      const cw = this.cellW;
      const ch = this.cellH;

      // 1. Render subtle rising ASCII steam from spout tip (col ~78, row 15) & lid (col ~41, row 6)
      for (let r = 0; r < 17; r++) {
        for (let c = 28; c < COLS; c++) {
          const idx = r * COLS + c;
          if (kind[idx] !== 0) continue;

          let steamVal = 0;

          // Primary spout steam plume rising from (col 78.5, row 15)
          if (r <= 15 && c >= 64) {
            const heightAboveSpout = 15.2 - r; // 0..15.2
            const sway =
              Math.sin(r * 0.42 + t * 2.35) * (1.2 + heightAboveSpout * 0.16) +
              Math.cos(r * 0.25 + t * 1.4) * 0.85;
            // Gentle pointer wind deflection
            const ptrWind =
              p.strength > 0.02
                ? clamp((c - p.x) / 14, -1.8, 1.8) *
                  Math.exp(-((c - p.x) * (c - p.x) * 0.012 + (r - p.y) * (r - p.y) * 0.04)) *
                  p.strength *
                  2.6
                : 0;
            const plumeCenter = 78.2 - heightAboveSpout * 0.22 + sway + ptrWind;
            const spread = 1.85 + heightAboveSpout * 0.28;
            const dx = (c - plumeCenter) / spread;
            const verticalFade =
              clamp(heightAboveSpout / 1.8, 0, 1) * clamp(1 - heightAboveSpout / 16.0, 0, 1);
            const curlNoise =
              0.6 +
              0.4 * Math.sin(r * 0.72 + t * 3.8 + c * 0.28) * Math.cos(r * 0.35 - t * 2.1);
            const spoutSteam = Math.exp(-dx * dx * 1.35) * verticalFade * curlNoise;
            if (spoutSteam > steamVal) steamVal = spoutSteam;
          }

          // Secondary delicate lid steam wisp rising from (col 41, row 6)
          if (r <= 6 && c >= 34 && c <= 49) {
            const hLid = 6.2 - r;
            const sway2 = Math.sin(r * 0.65 + t * 1.9 + 1.4) * (0.9 + hLid * 0.2);
            const dx2 = (c - (41.0 + sway2)) / (2.0 + hLid * 0.35);
            const fade2 = clamp(hLid / 1.4, 0, 1) * clamp(1 - hLid / 6.5, 0, 1);
            const curl2 = 0.55 + 0.45 * Math.sin(r * 0.9 + t * 3.1 - c * 0.35);
            const lidSteam = Math.exp(-dx2 * dx2 * 1.55) * fade2 * curl2 * 0.68;
            if (lidSteam > steamVal) steamVal = lidSteam;
          }

          if (steamVal > 0.12) {
            const rampIdx = clamp(
              Math.floor(steamVal * (STEAM_RAMP.length - 1)),
              1,
              STEAM_RAMP.length - 1
            );
            const glyph = STEAM_RAMP[rampIdx];
            const alpha = clamp(steamVal * 0.82 * settleWave, 0, 0.85);
            const sc = theme.steam;
            ctx.fillStyle = `rgba(${sc[0]}, ${sc[1]}, ${sc[2]}, ${alpha.toFixed(3)})`;
            ctx.fillText(glyph, ox + (c + 0.5) * cw, oy + (r + 0.5) * ch);
          }
        }
      }

      // 2. Render Teapot Body + Glowing `>_` Prompt
      for (let r = 6; r < ROWS; r++) {
        for (let c = 0; c < COLS; c++) {
          const idx = r * COLS + c;
          const cellKind = kind[idx];
          if (cellKind === 0) continue;

          const px = ox + (c + 0.5) * cw;
          const py = oy + (r + 0.5) * ch;

          // Interactive pointer & ripple energy
          let energy = 0;
          if (p.strength > 0.01) {
            const dx = (c - p.x) * 0.58;
            const dy = r - p.y;
            const d2 = dx * dx + dy * dy;
            energy += Math.exp(-d2 / 26.0) * p.strength;
          }
          for (let ri = 0; ri < this.ripples.length; ri++) {
            const rp = this.ripples[ri];
            const age = t - rp.born;
            const radius = age * 28.0;
            const dx = (c - rp.x) * 0.58;
            const dy = r - rp.y;
            const dist = Math.sqrt(dx * dx + dy * dy);
            const ring = Math.exp(-Math.pow((dist - radius) * 0.48, 2)) * Math.max(0, 1 - age / 1.7);
            energy += ring * 1.15;
          }

          if (cellKind === 1) {
            // Teapot body silhouette
            const eDist = edgeDist[idx];
            const isRim = eDist <= 1.45;

            // Smooth dual-harmonic flowing wave across the teapot
            const w1 = Math.sin(c * 0.13 - t * 1.55 + r * 0.18);
            const w2 = Math.cos(r * 0.26 - c * 0.07 + t * 1.05);
            const w3 = Math.sin((c + r) * 0.09 - t * 0.72);
            const wave = (w1 * 0.45 + w2 * 0.35 + w3 * 0.2) * 0.5 + 0.5; // 0..1

            let lum = domeShade[idx] * 0.64 + wave * 0.34;
            if (isRim) {
              const rimSweep = 0.5 + 0.5 * Math.sin(c * 0.18 - r * 0.22 - t * 1.85);
              lum = clamp(0.72 + rimSweep * 0.28, 0.7, 1.0);
            }
            lum = clamp(lum + energy * 0.42, 0.12, 1.0);

            // Glyph selection
            let glyph;
            if (isRim) {
              const rIdx = clamp(Math.floor(lum * (RIM_RAMP.length - 1)), 0, RIM_RAMP.length - 1);
              glyph = RIM_RAMP[rIdx];
            } else {
              const bIdx = clamp(
                Math.floor(lum * (BODY_RAMP.length - 1)),
                1,
                BODY_RAMP.length - 1
              );
              glyph = BODY_RAMP[bIdx];
            }

            // Color interpolation across theme gradient
            let rgb;
            if (isRim) {
              rgb = mixRgb(theme.bodyHigh, theme.rim, 0.45 + 0.55 * wave);
            } else if (lum < 0.5) {
              rgb = mixRgb(theme.bodyLow, theme.bodyMid, lum * 2.0);
            } else {
              rgb = mixRgb(theme.bodyMid, theme.bodyHigh, (lum - 0.5) * 2.0);
            }

            // Subtle phosphor-green bounce light around `>` and blinking `_`
            const pGlow = clamp(1 - promptDist[idx] / 4.2, 0, 1);
            const cGlow = clamp(1 - cursorDist[idx] / 4.4, 0, 1) * cursorEnv;
            const bounce = clamp(pGlow * 0.28 + cGlow * 0.34, 0, 0.55);
            if (bounce > 0.02) {
              rgb = mixRgb(rgb, theme.prompt, bounce);
            }

            // Interactive hover / ripple warm mint-gold shift
            if (energy > 0.05) {
              rgb = mixRgb(rgb, theme.pointerTint, clamp(energy * 0.55, 0, 0.72));
            }

            const alpha = (isRim ? 0.98 : clamp(0.56 + lum * 0.44, 0.52, 0.96)) * settleWave;
            ctx.fillStyle = `rgba(${rgb[0]}, ${rgb[1]}, ${rgb[2]}, ${alpha.toFixed(3)})`;
            ctx.fillText(glyph, px, py);
          } else if (cellKind === 2) {
            // Static glowing `>` prompt chevron
            const pulse = 0.88 + 0.12 * Math.sin(t * 2.6 + c * 0.22 - r * 0.3);
            const rgb = mixRgb(theme.prompt, theme.promptCore, clamp((pulse - 0.8) * 2.4 + energy * 0.4, 0, 1));
            const charIdx = Math.floor(Math.abs(Math.sin(t * 1.3 + c * 0.5 + r)) * PROMPT_CHEVRON_CHARS.length);
            const glyph = energy > 0.45 ? "»" : PROMPT_CHEVRON_CHARS[charIdx % PROMPT_CHEVRON_CHARS.length];

            ctx.save();
            ctx.shadowColor = theme.promptGlow;
            ctx.shadowBlur = theme.isLight ? 4 : 12;
            ctx.fillStyle = `rgb(${rgb[0]}, ${rgb[1]}, ${rgb[2]})`;
            ctx.fillText(glyph, px, py);
            ctx.restore();
          } else if (cellKind === 3) {
            // Blinking `_` cursor bar from frame 0 -> frame 1 of teatime-animated.webp
            if (cursorEnv > 0.04) {
              const rgb = mixRgb(theme.prompt, theme.promptCore, clamp(cursorEnv * 0.42 + energy * 0.35, 0, 1));
              const glyph = cursorEnv > 0.45 ? "━" : "─";

              ctx.save();
              ctx.shadowColor = theme.promptGlow;
              ctx.shadowBlur = (theme.isLight ? 4 : 13) * cursorEnv;
              ctx.fillStyle = `rgba(${rgb[0]}, ${rgb[1]}, ${rgb[2]}, ${clamp(cursorEnv, 0, 1).toFixed(3)})`;
              ctx.fillText(glyph, px, py);
              ctx.restore();
            } else {
              // When cursor blinks OFF, show the dark teapot body underneath seamlessly (just like frame 1!)
              const wave = 0.5 + 0.5 * Math.sin(c * 0.14 - t * 1.5 + r * 0.2);
              const rgb = mixRgb(theme.bodyLow, theme.bodyMid, wave * 0.55);
              ctx.fillStyle = `rgba(${rgb[0]}, ${rgb[1]}, ${rgb[2]}, 0.58)`;
              ctx.fillText(BODY_RAMP[2 + Math.floor(wave * 2)], px, py);
            }
          }
        }
      }
    }
  }

  window.TeatimeAsciiLogo = TeatimeAsciiLogo;
})();
