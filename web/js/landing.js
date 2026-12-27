/* WTF landing page: the browser, sequence, viewer, tasks and search demos.
   No footage is shipped. Every picture is rendered here from a few small
   scene-linear "plates" (a rainy street at night, desert dunes at dusk, a
   forest, an interview room), with real highlights well over 1.0, and shown
   through the same choice of views WTF offers: an ACES 1.0 SDR look (Stephen
   Hill's fit of the RRT + sRGB ODT, MIT licence, from his BakingLab), the
   un-tone-mapped sRGB view, or no view at all. WTF itself uses OCIO's own
   ACES transforms; this fit is close, not identical.
   The viewer demo really does what WTF's large view does: it fills a RAM
   cache from the playhead, plays from it with J/K/L, drops frames that
   aren't in yet, and flags missing frames on the scrub bar. */
(function () {
    'use strict';

    const reduceMotion = window.matchMedia('(prefers-reduced-motion: reduce)').matches;

    /* ---------------- header + reveal ---------------- */
    const header = document.querySelector('.site-header');
    const onScroll = () => header && header.classList.toggle('scrolled', window.scrollY > 8);
    window.addEventListener('scroll', onScroll, { passive: true });
    onScroll();

    if ('IntersectionObserver' in window && !reduceMotion) {
        const io = new IntersectionObserver((entries) => {
            for (const e of entries) if (e.isIntersecting) { e.target.classList.add('in'); io.unobserve(e.target); }
        }, { rootMargin: '0px 0px -8% 0px' });
        document.querySelectorAll('.reveal').forEach((el) => io.observe(el));
    } else {
        document.querySelectorAll('.reveal').forEach((el) => el.classList.add('in'));
    }

    /* ---------------- sisters menu ----------------
       Hover opens it on pointer devices (CSS). Click/keyboard toggles .open. */
    const sis = document.querySelector('.sisters');
    if (sis) {
        const btn = sis.querySelector('.sisters-btn');
        const set = (on) => { sis.classList.toggle('open', on); btn.setAttribute('aria-expanded', on); };
        btn.addEventListener('click', () => set(!sis.classList.contains('open')));
        document.addEventListener('click', (e) => { if (!sis.contains(e.target)) set(false); });
        document.addEventListener('keydown', (e) => {
            if (e.key === 'Escape' && sis.classList.contains('open')) { set(false); btn.focus(); }
        });
    }

    /* ---------------- copy buttons ---------------- */
    async function copyText(btn, text) {
        try {
            await navigator.clipboard.writeText(text);
            btn.textContent = 'Copied';
        } catch (_) {
            btn.textContent = 'Select & copy';
        }
        setTimeout(() => { btn.textContent = 'Copy'; }, 1600);
    }
    document.querySelectorAll('[data-copy]').forEach((btn) => {
        btn.addEventListener('click', () => {
            const src = document.getElementById(btn.dataset.copy);
            copyText(btn, [...src.querySelectorAll('[data-cmd]')].map((n) => n.textContent).join('\n'));
        });
    });

    const clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v));
    const el = (tag, cls, html) => {
        const n = document.createElement(tag);
        if (cls) n.className = cls;
        if (html != null) n.innerHTML = html;
        return n;
    };
    const esc = (s) => String(s).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));
    /** Run `fn` the first time `node` comes into view. */
    function whenSeen(node, fn) {
        if (!('IntersectionObserver' in window)) { fn(); return; }
        const io = new IntersectionObserver((es) => {
            if (es.some((e) => e.isIntersecting)) { io.disconnect(); fn(); }
        }, { rootMargin: '200px 0px' });
        io.observe(node);
    }

    /* =====================================================================
       Colour: scene-linear in, display code values out
       ===================================================================== */
    const LUT_N = 16384;
    const SRGB = new Uint8ClampedArray(LUT_N + 1);
    for (let i = 0; i <= LUT_N; i++) {
        const v = i / LUT_N;
        SRGB[i] = Math.round(255 * (v <= 0.0031308 ? 12.92 * v : 1.055 * Math.pow(v, 1 / 2.4) - 0.055));
    }
    const enc = (v) => (v <= 0 ? 0 : v >= 1 ? 255 : SRGB[(v * LUT_N) | 0]);
    const rrt = (v) => (v * (v + 0.0245786) - 0.000090537) / (v * (0.983729 * v + 0.4329510) + 0.238081);

    /** Write linear `px` into `d` at `i` through `view`. */
    function display(px, view, d, i) {
        let r = px[0], g = px[1], b = px[2];
        if (view === 'aces') {
            // Hill's ACESFitted: sRGB-linear -> (RRT saturation + AP1) -> RRT/ODT curve -> sRGB-linear.
            const a = rrt(0.59719 * r + 0.35458 * g + 0.04823 * b);
            const c = rrt(0.07600 * r + 0.90834 * g + 0.01566 * b);
            const e = rrt(0.02840 * r + 0.13383 * g + 0.83777 * b);
            r = 1.60475 * a - 0.53108 * c - 0.07367 * e;
            g = -0.10208 * a + 1.10813 * c - 0.00605 * e;
            b = -0.00327 * a - 0.07276 * c + 1.07602 * e;
        }
        if (view === 'raw') {           // linear values straight onto the screen: what an unmanaged viewer does
            d[i] = r * 255; d[i + 1] = g * 255; d[i + 2] = b * 255;
        } else {
            d[i] = enc(r); d[i + 1] = enc(g); d[i + 2] = enc(b);
        }
        d[i + 3] = 255;
    }

    /* =====================================================================
       Scenes: each returns a function (u, v, px) for frame time t in [0, 1]
       ===================================================================== */
    const A = 16 / 9;
    const hash = (n) => { const s = Math.sin(n * 12.9898 + 78.233) * 43758.5453; return s - Math.floor(s); };
    const fract = (x) => x - Math.floor(x);

    const SCENES = {
        /* A rainy street at night: lamps, lit windows, a car's headlights,
           all reflected in the wet road. Lamps peak around 20, headlights 40. */
        street(t, seed) {
            const H = 0.6;
            const lamps = [];
            for (let i = 0; i < 4; i++) lamps.push([0.09 + 0.27 * i + 0.05 * hash(seed * 3 + i), 0.33 + 0.03 * hash(seed + i * 7)]);
            const bld = [];
            for (let b = 0; b < 8; b++) bld.push(0.12 + 0.3 * hash(b * 3.7 + seed * 11));
            const cx = -0.14 + 1.26 * t, cy = 0.7;
            const heads = [[cx + 0.1, cy - 0.006], [cx + 0.085, cy - 0.002]];
            const rainT = t * 2.4;
            return (u, v, px) => {
                let r, g, b;
                if (v < H) {
                    const s = v / H;
                    r = 0.012 + 0.018 * s; g = 0.016 + 0.02 * s; b = 0.035 + 0.03 * s;
                    const gl = Math.exp(-(H - v) * 16);
                    r += 0.09 * gl; g += 0.05 * gl; b += 0.02 * gl;
                    const bi = Math.min(7, Math.floor(u * 8)), top = H - bld[bi];
                    if (v > top) {
                        r = 0.006; g = 0.006; b = 0.008;
                        const wx = u * 48, wy = (v - top) * 44;
                        const fx = wx - Math.floor(wx), fy = wy - Math.floor(wy);
                        if (fx > 0.28 && fx < 0.72 && fy > 0.3 && fy < 0.78) {
                            const id = Math.floor(wx) * 97 + Math.floor(wy) * 13 + seed * 31;
                            if (hash(id) > 0.6) {
                                const k = 0.2 + 1.4 * hash(id + 0.5);
                                if (hash(id + 1.3) > 0.8) { r += 0.45 * k; g += 0.6 * k; b += 0.9 * k; } else { r += k; g += 0.62 * k; b += 0.3 * k; }
                            }
                        }
                    }
                } else {
                    const d = (v - H) / (1 - H);
                    r = 0.006 + 0.012 * d; g = 0.006 + 0.012 * d; b = 0.008 + 0.014 * d;
                    // lane dashes in perspective
                    const lane = Math.abs((u - 0.5) * A) - (v - H) * 0.05;
                    if (lane < (v - H) * 0.035 && fract((1 / (v - H + 0.02)) * 0.6 + t * 3) < 0.5) { r += 0.03; g += 0.03; b += 0.028; }
                }
                for (let i = 0; i < 4; i++) {
                    const lx = lamps[i][0], ly = lamps[i][1];
                    if (v > ly && v < H + 0.004 && Math.abs((u - lx) * A) < 0.0024) { r = 0.004; g = 0.004; b = 0.005; }
                }
                if (v > cy - 0.04 && v < cy + 0.012 && u > cx && u < cx + 0.1) { r = 0.004; g = 0.004; b = 0.005; }
                const refl = v > H ? 0.6 * (1 - 0.5 * (v - H) / (1 - H)) : 0;
                const vm = 2 * H - v;
                for (let i = 0; i < 4; i++) {
                    const lx = lamps[i][0], ly = lamps[i][1];
                    const dx = (u - lx) * A, dy = v - ly, d2 = dx * dx + dy * dy;
                    if (d2 < 0.08) {
                        const k = 20 * Math.exp(-d2 * 5000) + 1.1 * Math.exp(-d2 * 90);
                        r += k; g += 0.62 * k; b += 0.3 * k;
                    }
                    if (refl) {
                        const rx = dx * 2.2, ry = (vm - ly) * 0.28, rd = rx * rx + ry * ry;
                        if (rd < 0.03) { const k = refl * 5 * Math.exp(-rd * 700); r += k; g += 0.62 * k; b += 0.3 * k; }
                    }
                }
                for (let i = 0; i < 2; i++) {
                    const hx = heads[i][0], hy = heads[i][1];
                    const dx = (u - hx) * A, dy = v - hy, d2 = dx * dx + dy * dy;
                    if (d2 < 0.08) {
                        const k = 40 * Math.exp(-d2 * 9000) + 1.4 * Math.exp(-d2 * 160);
                        r += 0.85 * k; g += 0.92 * k; b += k;
                    }
                    if (u > hx && dy > -0.02 && dy < 0.05) {          // the beam on the wet road ahead
                        const k = 0.5 * Math.exp(-(dy - 0.02) * (dy - 0.02) * 2500) * Math.exp(-(u - hx) * 5);
                        r += 0.85 * k; g += 0.92 * k; b += k;
                    }
                    if (refl) {
                        const rx = dx * 2.6, ry = (vm - hy) * 0.3, rd = rx * rx + ry * ry;
                        if (rd < 0.03) { const k = refl * 7 * Math.exp(-rd * 900); r += 0.85 * k; g += 0.92 * k; b += k; }
                    }
                }
                const col = Math.floor(u * 240), fu = u * 240 - col;
                if (fu < 0.12) {
                    const pos = hash(col * 0.77 + seed) + rainT * (0.7 + 0.6 * hash(col * 1.31));
                    const fr = fract(v * 1.3 - pos);
                    if (fr < 0.05) { const k = 0.06 * (1 - fr / 0.05); r += k; g += 1.05 * k; b += 1.2 * k; }
                }
                px[0] = r; px[1] = g; px[2] = b;
            };
        },

        /* Dunes at dusk, backlit by a low sun (about 60 at its core). */
        desert(t, seed) {
            const H = 0.6;
            const sx = 0.62 + 0.12 * hash(seed), sy = 0.47 + 0.04 * t;
            const pan = t * 0.1 + seed * 0.37;
            const haze = [0.5, 0.28, 0];
            return (u, v, px) => {
                const s = Math.min(1, v / H), s3 = s * s * s;
                let r = 0.045 + 1.7 * s3, g = 0.06 + 0.64 * s3, b = 0.17 + 0.1 * s - 0.08 * s3;
                const dx = (u - sx) * A, dy = v - sy, d2 = dx * dx + dy * dy;
                const core = Math.exp(-d2 * 4000), wide = Math.exp(-Math.sqrt(d2) * 7);
                r += 60 * core + 2.4 * wide; g += 38 * core + 1.05 * wide; b += 16 * core + 0.3 * wide;
                for (let k = 2; k >= 0; k--) {
                    const uu = u + pan * (k + 1) * 0.6;
                    const yk = H - 0.04 + 0.075 * k + 0.035 * Math.sin(uu * (4 + 2 * k) * 3.1) + 0.014 * Math.sin(uu * 17 + k * 2);
                    if (v > yk) {
                        const rim = Math.exp(-(v - yk) * 55);
                        const hz = haze[k];
                        r = (0.05 + 0.65 * rim) * (1 - hz) + 0.75 * hz;
                        g = (0.026 + 0.3 * rim) * (1 - hz) + 0.32 * hz;
                        b = (0.014 + 0.09 * rim) * (1 - hz) + 0.13 * hz;
                        break;
                    }
                }
                px[0] = r; px[1] = g; px[2] = b;
            };
        },

        /* A misty forest, backlit by the sun behind the trees (about 1.6 at
           its brightest), trunks fading into the haze with distance. */
        forest(t, seed) {
            const trunks = [];
            for (let i = 0; i < 16; i++) {
                const dp = 0.15 + 0.85 * hash(i * 9.7 + seed);
                trunks.push([hash(i * 5.1 + seed), 0.003 + 0.022 * dp * (0.6 + 0.6 * hash(i * 2.3 + seed)), dp]);
            }
            trunks.sort((p, q) => p[2] - q[2]);
            const sx = 0.55 + 0.2 * hash(seed + 4);
            return (u, v, px) => {
                const up = 1 - v;
                const gu = u - sx, gv = v - 0.28;
                const sun = Math.exp(-(gu * gu * 7 + gv * gv * 6));
                const mist = 0.35 + 0.65 * up;
                let r = (0.08 + 1.5 * sun) * mist, g = (0.11 + 1.45 * sun) * mist, b = (0.08 + 1.0 * sun) * mist;
                const ground = 0.76 + 0.025 * Math.sin(u * 9 + seed);
                if (v > ground) {
                    const k = Math.exp(-(v - ground) * 9);
                    r = 0.02 + 0.12 * k; g = 0.028 + 0.14 * k; b = 0.012 + 0.08 * k;
                }
                for (let i = 0; i < trunks.length; i++) {
                    const x0 = trunks[i][0], wd = trunks[i][1], dp = trunks[i][2];
                    const xx = fract(x0 - t * 0.1 * dp);
                    const e = (u - xx) / wd;
                    if (e > -1 && e < 1 && v < ground + 0.07 * dp) {
                        const rim = Math.max(0, Math.abs(e) - 0.6) * 2.5 * sun * 1.4;
                        const fog = Math.pow(1 - dp, 1.4) * 0.9;
                        r = (0.018 + rim) * (1 - fog) + r * fog;
                        g = (0.016 + 0.95 * rim) * (1 - fog) + g * fog;
                        b = (0.01 + 0.7 * rim) * (1 - fog) + b * fog;
                    }
                }
                const canopy = 0.1 + 0.06 * Math.sin(u * 31 + seed) * Math.sin(u * 7) + 0.03 * Math.sin(u * 83);
                if (v < canopy) { const k = clamp((canopy - v) * 30, 0, 1); r = r * (1 - k) + 0.012 * k; g = g * (1 - k) + 0.024 * k; b = b * (1 - k) + 0.01 * k; }
                const sh = Math.sin(Math.atan2(v - 0.05, u - sx) * 22 + seed);
                if (sh > 0.8 && v > 0.12) { const k = (sh - 0.8) * 1.2 * up * (0.2 + sun); r += k; g += 0.92 * k; b += 0.65 * k; }
                px[0] = r; px[1] = g; px[2] = b;
            };
        },

        /* An interview: someone against a bright window (about 4), a lamp. */
        room(t, seed) {
            const hx = 0.4 + 0.008 * Math.sin(t * 12.566 + seed), hy = 0.43;
            return (u, v, px) => {
                const up = 1 - v;
                let r = 0.1 * (0.55 + 0.45 * up), g = 0.068 * (0.55 + 0.45 * up), b = 0.046 * (0.55 + 0.45 * up);
                const ldx = (u - 0.11) * A, ldy = v - 0.7, ld = ldx * ldx + ldy * ldy;
                const lg = Math.exp(-ld * 6), bulb = Math.exp(-ld * 2500);
                r += 0.5 * lg + 14 * bulb; g += 0.28 * lg + 8.5 * bulb; b += 0.1 * lg + 3.4 * bulb;
                if (u > 0.62 && u < 0.93 && v > 0.1 && v < 0.62) {
                    if (Math.abs(u - 0.775) < 0.005 || Math.abs(v - 0.36) < 0.008) { r = 0.03; g = 0.025; b = 0.02; } else {
                        const k = 1 - 0.25 * v;
                        r = 3.2 * k; g = 3.5 * k; b = 4.0 * k;
                        if (v > 0.38 && Math.sin(u * 40 + seed) * Math.sin(v * 30) > 0.45) { r *= 0.3; g *= 0.42; b *= 0.28; }
                    }
                } else {
                    const wx = Math.max(0.62 - u, u - 0.93, 0) * A, wy = Math.max(0.1 - v, v - 0.62, 0);
                    const sp = 0.32 * Math.exp(-Math.sqrt(wx * wx + wy * wy) * 7);
                    r += sp; g += 1.05 * sp; b += 1.15 * sp;
                }
                const hdx = (u - hx) * A, hdy = v - hy;
                const head = (hdx * hdx) / 0.0115 + (hdy * hdy) / 0.0225 < 1;
                const sdx = hdx, sdy = v - 0.98;
                const body = (sdx * sdx) / 0.16 + (sdy * sdy) / 0.09 < 1;
                const neck = Math.abs(hdx) < 0.045 && v > hy && v < 0.76;
                if (head || neck) {
                    const k = 2.4 * Math.pow(Math.max(0, hdx / 0.107), 4);
                    const hair = head && hdy < -0.07;
                    r = (hair ? 0.022 : 0.16) + k; g = (hair ? 0.015 : 0.09) + 0.98 * k; b = (hair ? 0.01 : 0.06) + 1.02 * k;
                } else if (body) {
                    const k = 1.1 * Math.pow(Math.max(0, sdx / 0.4), 6);
                    r = 0.03 + k; g = 0.034 + 0.98 * k; b = 0.05 + 1.02 * k;
                }
                px[0] = r; px[1] = g; px[2] = b;
            };
        },
    };

    const PX = [0, 0, 0];
    /** Render `scene` at time `t` into a new ImageData, through `view`. */
    function render(scene, w, h, t, seed, view) {
        const img = new ImageData(w, h);
        const d = img.data, f = SCENES[scene](t, seed);
        let i = 0;
        for (let y = 0; y < h; y++) {
            const v = (y + 0.5) / h;
            for (let x = 0; x < w; x++) {
                f((x + 0.5) / w, v, PX);
                display(PX, view, d, i);
                i += 4;
            }
        }
        return img;
    }

    /** A sound file's picture: its waveform, drawn as WTF draws one. */
    function drawWave(canvas, seed) {
        const ctx = canvas.getContext('2d'), w = canvas.width, h = canvas.height;
        ctx.fillStyle = '#2b2b2b'; ctx.fillRect(0, 0, w, h);
        ctx.fillStyle = '#9b9b9b';
        const mid = h / 2, n = Math.floor(w / 2);
        for (let i = 0; i < n; i++) {
            const x = i / n;
            const env = 0.35 + 0.25 * Math.sin(x * 9 + seed) + 0.2 * Math.sin(x * 23 + seed * 2);
            const a = clamp(env * (0.55 + 0.45 * hash(i * 1.7 + seed)), 0.04, 0.95) * mid * 0.9;
            ctx.fillRect(i * 2, mid - a, 1.4, a * 2);
        }
    }

    function thumb(cls) {
        const t = el('div', 'thumb' + (cls ? ' ' + cls : ''));
        const c = document.createElement('canvas');
        t.appendChild(c);
        return { box: t, canvas: c };
    }

    /* =====================================================================
       Hero: the browser (any file manager vs WTF, hover-scrub, header)
       ===================================================================== */
    const ITEMS = [
        {
            kind: 'seq', name: 'sh010_plate.####.exr', badge: 'EXR', scene: 'street', seed: 1,
            first: 1001, last: 1240, missing: [1131, 1132], frameSize: '31.4 MB', stem: 'sh010_plate', ext: 'exr',
            meta: [['Format', 'OpenEXR · half · PIZ'], ['Size', '3840 × 2160'], ['Channels', 'R G B A · depth.Z'],
                ['Colour', 'ACEScg <small>from the header</small>'], ['Timecode', '01:00:41:17 · 24 fps'],
                ['Frames', '238 of 240 · <span class="miss">1131–1132 missing</span>']],
        },
        {
            kind: 'seq', name: 'sh020_plate.####.exr', badge: 'EXR', scene: 'desert', seed: 2,
            first: 1001, last: 1096, missing: [], frameSize: '24.9 MB', stem: 'sh020_plate', ext: 'exr',
            meta: [['Format', 'OpenEXR · half · DWAA'], ['Size', '4096 × 2160'], ['Channels', 'R G B'],
                ['Colour', 'Linear Rec.709 <small>(assumed)</small>'], ['Timecode', '02:14:08:03 · 24 fps'], ['Frames', '96 · none missing']],
        },
        {
            kind: 'seq', name: 'sh030_cleanplate.####.dpx', badge: 'DPX', scene: 'forest', seed: 3,
            first: 1001, last: 1150, missing: [], frameSize: '33.2 MB', stem: 'sh030_cleanplate', ext: 'dpx',
            meta: [['Format', 'DPX · 10-bit'], ['Size', '3840 × 2160'], ['Transfer', 'Printing density'],
                ['Colour', 'As stored'], ['Timecode', '03:02:11:00 · 25 fps'], ['Frames', '150 · none missing']],
        },
        {
            kind: 'video', name: 'interview_A001.mov', badge: 'MOV', scene: 'room', seed: 4, sub: '04:12 · 3840×2160', size: '41.6 GB',
            meta: [['Codec', 'ProRes 422 HQ · 10-bit'], ['Size', '3840 × 2160 · 23.976 fps'], ['Sound', '2 ch · 48 kHz · 24-bit'],
                ['Timecode', '14:22:05:11'], ['Length', '00:04:12']],
        },
        {
            kind: 'audio', name: 'rain_amb_01.wav', badge: 'WAV', seed: 5, sub: '01:36 · 48 kHz', size: '55.3 MB',
            meta: [['Format', 'WAV · 24-bit · 48 kHz'], ['Channels', '2'], ['Length', '00:01:36'], ['Timecode', 'BWF 01:00:00:00']],
        },
        { kind: 'dir', name: 'reference', sub: '23 items', meta: [['Folder', '23 items'], ['On', 'the server: read-only']] },
    ];
    const SAMPLES = 20;                 // hover-scrub frames per clip, as in WTF
    const TW = 256, TH = 144;           // thumbnail canvas size
    const frames = (it) => it.last - it.first + 1 - it.missing.length;
    const subline = (it) => {
        if (it.kind === 'seq') {
            const r = `[${it.first}–${it.last}]`;
            return it.missing.length ? `${r} · <span class="miss">${it.missing.length} missing</span>` : r;
        }
        return esc(it.sub);
    };

    const browser = document.getElementById('browser');
    if (browser) {
        const cellsEl = browser.querySelector('.cells');
        const flatEl = browser.querySelector('.flat');
        const detailEl = browser.querySelector('.detail');
        const countEl = browser.querySelector('.count');
        const hintEl = browser.querySelector('.hint');
        const hintWtf = hintEl.textContent;
        cellsEl.setAttribute('role', 'listbox');
        cellsEl.setAttribute('aria-label', 'Items in this folder');

        // Hover-scrub: a clip's 20 samples are made only when it's hovered:
        // the one under the cursor first, then the rest, nearest first.
        const scrubQueue = new Set();
        let scrubbing = false;
        function pumpScrub() {
            if (scrubbing) return;
            scrubbing = true;
            const step = () => {
                const t0 = performance.now();
                for (const job of scrubQueue) {
                    const it = job.it;
                    let best = -1, bd = 1e9;
                    for (let i = 0; i < SAMPLES; i++) {
                        if (!it.samples[i] && Math.abs(i - it.want) < bd) { best = i; bd = Math.abs(i - it.want); }
                    }
                    if (best < 0 || !it.hovered) { scrubQueue.delete(job); continue; }
                    it.samples[best] = render(it.scene, TW, TH, best / (SAMPLES - 1), it.seed, 'aces');
                    if (best === it.want) it.ctx.putImageData(it.samples[best], 0, 0);
                    if (performance.now() - t0 > 8) break;
                }
                if (scrubQueue.size) requestAnimationFrame(step); else scrubbing = false;
            };
            requestAnimationFrame(step);
        }

        let selected = 0;
        const cellEls = [];
        ITEMS.forEach((it, idx) => {
            const li = el('li', 'cell');
            li.setAttribute('role', 'option');
            li.tabIndex = idx === 0 ? 0 : -1;
            const { box, canvas } = thumb();
            canvas.width = TW; canvas.height = TH;
            if (it.kind === 'dir') {
                canvas.remove();
                box.appendChild(el('span', 'folder'));
            } else {
                box.appendChild(el('span', 'badge', it.badge));
                if (it.kind === 'audio') drawWave(canvas, it.seed);
                else {
                    it.ctx = canvas.getContext('2d');
                    it.samples = new Array(SAMPLES).fill(null);
                    it.poster = render(it.scene, TW, TH, 6 / (SAMPLES - 1), it.seed, 'aces');
                    it.samples[6] = it.poster;
                    it.ctx.putImageData(it.poster, 0, 0);
                    const line = el('span', 'scrubline');
                    box.appendChild(line);
                    const job = { it };
                    box.addEventListener('pointermove', (e) => {
                        const r = box.getBoundingClientRect();
                        const i = clamp(Math.floor(((e.clientX - r.left) / r.width) * SAMPLES), 0, SAMPLES - 1);
                        line.style.width = ((i + 1) / SAMPLES) * 100 + '%';
                        it.hovered = true;
                        if (i === it.want) return;
                        it.want = i;
                        if (it.samples[i]) it.ctx.putImageData(it.samples[i], 0, 0);
                        else { scrubQueue.add(job); pumpScrub(); }
                    });
                    box.addEventListener('pointerleave', () => {
                        it.hovered = false; it.want = -1;
                        it.ctx.putImageData(it.poster, 0, 0);
                    });
                }
            }
            it.canvas = it.kind === 'dir' ? null : canvas;
            li.appendChild(box);
            li.appendChild(el('div', 'cell-name', esc(it.name)));
            li.appendChild(el('div', 'cell-sub', subline(it)));
            li.addEventListener('click', () => select(idx, true));
            li.addEventListener('keydown', (e) => {
                const cols = Math.max(1, Math.round(cellsEl.clientWidth / (li.offsetWidth + 12)));
                const go = { ArrowRight: 1, ArrowLeft: -1, ArrowDown: cols, ArrowUp: -cols, Home: -99, End: 99 }[e.key];
                if (go == null) return;
                e.preventDefault();
                select(clamp(idx + go, 0, ITEMS.length - 1), true);
            });
            cellsEl.appendChild(li);
            cellEls.push(li);
        });

        function select(idx, focus) {
            selected = idx;
            cellEls.forEach((c, i) => {
                c.setAttribute('aria-selected', i === idx);
                c.tabIndex = i === idx ? 0 : -1;
            });
            if (focus) cellEls[idx].focus({ preventScroll: true });
            const it = ITEMS[idx];
            detailEl.innerHTML = '';
            if (it.canvas) {
                const { box, canvas } = thumb();
                canvas.width = TW; canvas.height = TH;
                canvas.getContext('2d').drawImage(it.canvas, 0, 0);
                if (it.poster) canvas.getContext('2d').putImageData(it.poster, 0, 0);
                detailEl.appendChild(box);
            }
            detailEl.appendChild(el('h5', '', esc(it.name)));
            if (it.kind === 'seq') detailEl.appendChild(el('div', 'pattern', `${frames(it)} files · ${it.frameSize} each`));
            else if (it.size) detailEl.appendChild(el('div', 'pattern', esc(it.size)));
            const dl = el('dl');
            for (const [k, v] of it.meta) {
                const row = el('div');
                row.appendChild(el('dt', '', esc(k)));
                row.appendChild(el('dd', '', v));
                dl.appendChild(row);
            }
            detailEl.appendChild(dl);
        }
        select(0, false);

        const fileCount = ITEMS.reduce((n, it) => n + (it.kind === 'seq' ? frames(it) : 1), 0);
        function buildFlat() {
            if (flatEl.childElementCount) return;
            const rows = [];
            for (const it of ITEMS) {
                if (it.kind !== 'seq') { rows.push([it.name, it.kind === 'dir' ? '—' : it.size, it.kind === 'dir']); continue; }
                const miss = new Set(it.missing);
                for (let f = it.first; f <= it.last; f++) if (!miss.has(f)) rows.push([`${it.stem}.${f}.${it.ext}`, it.frameSize, false]);
            }
            rows.sort((a, b) => a[0].localeCompare(b[0]));
            const frag = document.createDocumentFragment();
            for (const [name, size, dir] of rows) {
                const li = el('li');
                li.appendChild(el('i', dir ? 'dir' : ''));
                li.appendChild(el('span', '', esc(name)));
                li.appendChild(el('small', '', esc(size)));
                li.appendChild(el('small', '', 'Dec 12'));
                frag.appendChild(li);
            }
            flatEl.appendChild(frag);
        }

        const segBtns = browser.querySelectorAll('[data-as]');
        function show(as) {
            segBtns.forEach((b) => b.setAttribute('aria-pressed', b.dataset.as === as));
            const flat = as === 'flat';
            if (flat) buildFlat();
            flatEl.hidden = !flat;
            cellsEl.hidden = flat;
            detailEl.style.visibility = flat ? 'hidden' : '';
            countEl.innerHTML = flat
                ? `<b>${fileCount.toLocaleString('en-US')}</b> items`
                : `<b>${ITEMS.length}</b> items · ${fileCount.toLocaleString('en-US')} files`;
            hintEl.textContent = flat ? 'Two frames are missing in there somewhere. Can you see where?' : hintWtf;
            browser.querySelector('.pane-body').scrollTop = 0;
        }
        segBtns.forEach((b) => b.addEventListener('click', () => show(b.dataset.as)));
        show('wtf');
    }

    /* =====================================================================
       01 Sequence: copy as a pattern, Nuke Read or pull; the frame strip
       ===================================================================== */
    const seqDemo = document.getElementById('seq-demo');
    if (seqDemo) {
        const SRC = '/mnt/assets/rain_street/plates';
        const D = { first: 1001, last: 1240, missing: [1131, 1132] };
        const CLIPS = {
            hash: ['Copy path · ####', `${SRC}/sh010_plate.####.exr`],
            printf: ['Copy path · printf', `${SRC}/sh010_plate.%04d.exr`],
            houdini: ['Copy path · Houdini', `${SRC}/sh010_plate.$F4.exr`],
            nuke: ['Copy for Nuke · paste into the Node Graph',
                `Read {\n inputs 0\n file ${SRC}/sh010_plate.####.exr\n first ${D.first}\n last ${D.last}\n` +
                ` origfirst ${D.first}\n origlast ${D.last}\n origset true\n xpos 0\n ypos 0\n}`],
            pull: ['Pull to rain_street · Ctrl+P',
                `from  ${SRC}/sh010_plate.####.exr\nto    ~/shows/rain_street/02_assets/02_images/sh010_plate/\n` +
                `      238 files · 7.3 GB · each checked by size\n      logged in .wtf/pulls.toml`],
        };
        const what = seqDemo.querySelector('.clip-what');
        const text = seqDemo.querySelector('.clip-text');
        const btns = seqDemo.querySelectorAll('[data-copyas]');
        let current = 'hash';
        function pick(k) {
            current = k;
            btns.forEach((b) => b.setAttribute('aria-pressed', b.dataset.copyas === k));
            what.textContent = CLIPS[k][0];
            const t = esc(CLIPS[k][1]);
            text.innerHTML = k === 'nuke'
                ? t.replace(/^( ?)(\w+)( |\s\{)/gm, '$1<span class="k">$2</span>$3')
                : k === 'pull' ? t.replace(/^(from|to)/gm, '<span class="d">$1</span>') : t.replace(/(####|%04d|\$F4)/, '<span class="k">$1</span>');
        }
        btns.forEach((b) => b.addEventListener('click', () => pick(b.dataset.copyas)));
        seqDemo.querySelector('[data-copy-clip]').addEventListener('click', (e) => copyText(e.currentTarget, CLIPS[current][1]));
        pick('hash');

        const strip = seqDemo.querySelector('.framestrip canvas');
        function drawStrip() {
            const dpr = Math.min(2, window.devicePixelRatio || 1);
            const w = strip.clientWidth, h = strip.clientHeight;
            if (!w) return;
            strip.width = w * dpr; strip.height = h * dpr;
            const ctx = strip.getContext('2d');
            ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
            ctx.clearRect(0, 0, w, h);
            const n = D.last - D.first + 1, fw = w / n, miss = new Set(D.missing);
            for (let i = 0; i < n; i++) {
                const f = D.first + i;
                ctx.fillStyle = miss.has(f) ? '#f87171' : (f % 24 === 0 ? '#7a7a7a' : '#4a4a4a');
                const x = i * fw;
                ctx.fillRect(x, miss.has(f) ? 0 : 6, Math.max(1, fw - (fw > 3 ? 1 : 0)), miss.has(f) ? h : h - 12);
            }
        }
        drawStrip();
        window.addEventListener('resize', drawStrip);
    }

    /* =====================================================================
       02 Viewer: RAM cache, J/K/L playback, missing frames, views
       ===================================================================== */
    const viewer = document.getElementById('viewer');
    if (viewer) {
        const W = 512, H = 288;
        const FIRST = 1001, LAST = 1072, N = LAST - FIRST + 1;
        const MISSING = new Set([1041, 1042]);
        const stage = viewer.querySelector('.stage canvas');
        stage.width = W; stage.height = H;
        const sctx = stage.getContext('2d');
        const scrub = viewer.querySelector('.scrub');
        const scv = scrub.querySelector('canvas');
        const hudFrame = viewer.querySelector('.hud-frame');
        const hudSpeed = viewer.querySelector('.hud-speed');
        const missMsg = viewer.querySelector('.missing-msg');
        const timeEl = viewer.querySelector('.time');
        const readout = viewer.querySelector('.readout');
        const jkl = viewer.querySelectorAll('.jkl button');
        const viewBtns = viewer.querySelectorAll('[data-view]');

        let view = 'aces';
        let cache = new Array(N).fill(null);
        let cached = 0, frame = FIRST, speed = 0, acc = 0, dropped = 0, shown = -1;
        let fillStart = 0, fillDone = 0, fillMs = 0, visible = false, started = false;

        const tOf = (f) => (f - FIRST) / (N - 1);
        function resetCache() {
            cache = new Array(N).fill(null);
            cached = 0; fillStart = performance.now(); fillDone = 0; shown = -1;
        }
        /** Next frame to fill: from the playhead, in the play direction, wrapping. */
        function nextToFill() {
            const dir = speed < 0 ? -1 : 1;
            for (let k = 0; k < N; k++) {
                const f = FIRST + ((((frame - FIRST) + dir * k) % N) + N) % N;
                if (!MISSING.has(f) && !cache[f - FIRST]) return f;
            }
            return -1;
        }
        function drawScrub() {
            const dpr = Math.min(2, window.devicePixelRatio || 1);
            const w = scrub.clientWidth, h = scrub.clientHeight;
            if (!w) return;
            if (scv.width !== Math.round(w * dpr)) { scv.width = Math.round(w * dpr); scv.height = Math.round(h * dpr); }
            const ctx = scv.getContext('2d');
            ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
            ctx.clearRect(0, 0, w, h);
            const fw = w / N;
            ctx.fillStyle = '#303030';
            ctx.fillRect(0, h / 2 - 2, w, 4);
            for (let i = 0; i < N; i++) {
                const f = FIRST + i, x = i * fw;
                if (MISSING.has(f)) { ctx.fillStyle = '#f87171'; ctx.fillRect(x, 4, Math.ceil(fw), h - 8); continue; }
                if (cache[i]) { ctx.fillStyle = 'rgba(34,197,94,.8)'; ctx.fillRect(x, 0, Math.ceil(fw), 4); }
                if (f % 8 === 0) { ctx.fillStyle = '#4d4d4d'; ctx.fillRect(x, h - 7, 1, 5); }
            }
            const px = ((frame - FIRST) + 0.5) * fw;
            ctx.fillStyle = '#fb923c';
            ctx.fillRect(px - 1, 0, 2, h);
        }
        function speedLabel() {
            if (!speed) return '';
            return speed > 0 ? `${speed}× ▶` : `◀ ${-speed}×`;
        }
        function paint() {
            const i = frame - FIRST;
            const miss = MISSING.has(frame);
            missMsg.hidden = !miss;
            if (miss) {
                missMsg.querySelector('b').textContent = frame;
                sctx.fillStyle = '#2b2b2b'; sctx.fillRect(0, 0, W, H);
                shown = frame;
            } else if (cache[i] && shown !== frame) {
                sctx.putImageData(cache[i], 0, 0);
                shown = frame;
            } else if (!cache[i] && speed === 0 && shown !== frame) {
                // Paused on a frame that isn't in yet: make it now, as WTF does on a step.
                cache[i] = render('street', W, H, tOf(frame), 7, view); cached++;
                sctx.putImageData(cache[i], 0, 0);
                shown = frame;
            }
            hudFrame.textContent = frame;
            hudSpeed.textContent = speedLabel();
            timeEl.textContent = `${frame} / ${LAST}`;
            scrub.setAttribute('aria-valuenow', frame);
            jkl.forEach((b) => b.classList.toggle('on',
                (b.dataset.key === 'l' && speed > 0) || (b.dataset.key === 'j' && speed < 0) || (b.dataset.key === 'k' && speed === 0 && started)));
            const total = N - MISSING.size;
            const fps = fillDone && fillMs ? Math.round(fillDone / (fillMs / 1000)) : 0;
            readout.innerHTML =
                `<span class="ram">RAM <b>${cached} / ${total}</b> frames</span>` +
                (fps ? `<span>filled at <b>${fps}</b> fps here</span>` : '') +
                `<span>dropped <b>${dropped}</b></span>` +
                `<span>${view === 'aces' ? 'ACES 1.0 SDR' : view === 'untonemapped' ? 'Un-tone-mapped' : 'No view: linear on screen'}</span>`;
            drawScrub();
        }

        let last = 0;
        function tick(now) {
            if (!visible) { last = 0; requestAnimationFrame(tick); return; }
            const dt = last ? Math.min(0.1, (now - last) / 1000) : 0;
            last = now;
            // Fill RAM from the playhead, within a slice of this frame's time.
            const t0 = performance.now();
            let f;
            while (performance.now() - t0 < 9 && (f = nextToFill()) >= 0) {
                const s = performance.now();
                cache[f - FIRST] = render('street', W, H, tOf(f), 7, view);
                cached++; fillDone++; fillMs += performance.now() - s;
            }
            if (speed) {
                acc += dt * 24 * Math.abs(speed);
                while (acc >= 1) {
                    acc -= 1;
                    frame = FIRST + ((((frame - FIRST) + Math.sign(speed)) % N) + N) % N;
                    if (!MISSING.has(frame) && !cache[frame - FIRST]) dropped++;
                }
            }
            paint();
            requestAnimationFrame(tick);
        }

        function key(k, shift) {
            started = true;
            if (k === 'k') speed = 0;
            else if (k === 'l') speed = speed <= 0 ? 1 : Math.min(8, speed * 2);
            else if (k === 'j') speed = speed >= 0 ? -1 : Math.max(-8, speed * 2);
            else if (k === 'right' || k === 'left') { speed = 0; frame = clamp(frame + (k === 'right' ? 1 : -1) * (shift ? 10 : 1), FIRST, LAST); }
            else if (k === 'home') { speed = 0; frame = FIRST; }
            else if (k === 'end') { speed = 0; frame = LAST; }
            acc = 0;
            paint();
        }
        jkl.forEach((b) => b.addEventListener('click', () => key(b.dataset.key)));
        viewer.addEventListener('keydown', (e) => {
            const k = { j: 'j', k: 'k', l: 'l', J: 'j', K: 'k', L: 'l', ArrowRight: 'right', ArrowLeft: 'left', Home: 'home', End: 'end' }[e.key];
            if (!k || e.ctrlKey || e.metaKey || e.altKey) return;
            e.preventDefault();
            key(k, e.shiftKey);
        });
        let dragging = false;
        const seekTo = (e) => {
            const r = scrub.getBoundingClientRect();
            frame = FIRST + clamp(Math.floor(((e.clientX - r.left) / r.width) * N), 0, N - 1);
            speed = 0; started = true;
            paint();
        };
        scrub.addEventListener('pointerdown', (e) => { dragging = true; scrub.setPointerCapture(e.pointerId); seekTo(e); });
        scrub.addEventListener('pointermove', (e) => { if (dragging) seekTo(e); });
        scrub.addEventListener('pointerup', () => { dragging = false; });
        viewBtns.forEach((b) => b.addEventListener('click', () => {
            view = b.dataset.view;
            viewBtns.forEach((x) => x.setAttribute('aria-pressed', x === b));
            resetCache(); fillMs = 0;
            paint();
        }));
        window.addEventListener('resize', drawScrub);

        sctx.fillStyle = '#2b2b2b'; sctx.fillRect(0, 0, W, H);
        if ('IntersectionObserver' in window) {
            new IntersectionObserver((es) => {
                visible = es.some((e) => e.isIntersecting);
                if (visible && !started && !reduceMotion) { started = true; speed = 1; }
            }, { threshold: 0.25 }).observe(viewer);
        } else visible = true;
        resetCache();
        paint();
        requestAnimationFrame(tick);
    }

    /* =====================================================================
       03 Tasks: what each makes, then a (simulated) run; never overwrites
       ===================================================================== */
    const taskDemo = document.getElementById('task-demo');
    if (taskDemo) {
        const SEL = [
            { name: 'sh010_plate.####.exr', base: 'sh010_plate', kind: 'seq', exr: true, gaps: '1131–1132' },
            { name: 'interview_A001.mov', base: 'interview_A001', kind: 'video', sound: true },
            { name: 'broll_rain.mp4', base: 'broll_rain', kind: 'video', sound: true },
        ];
        const nth = (n) => (n > 1 ? ` (${n})` : '');
        const TASKS = {
            review: {
                note: '<b>H.264 · mp4</b>, fitted inside HD. A movie to watch and send: small, plays anywhere.',
                out: (s, n) => ({ dir: '_transcodes/', file: `${s.base}_review${nth(n)}.mp4`,
                    extra: s.gaps ? `holds the last frame over ${s.gaps}, so it stays in sync` : s.kind === 'video' ? 'keeps its sound and timecode' : '' }),
            },
            proxy: {
                note: '<b>ProRes 422 Proxy (ffmpeg)</b>, half size, in <code>Proxy/</code> under the same name: Resolve finds them.',
                out: (s, n) => n > 1
                    ? { dir: 'Proxy/', file: `${s.base}.mov`, skip: 'left alone: newer than its source' }
                    : { dir: 'Proxy/', file: `${s.base}.mov` },
            },
            editorial: {
                note: '<b>ProRes 422 HQ (ffmpeg)</b>, sound as 24-bit PCM. For the edit: 10-bit and light to decode.',
                out: (s, n) => ({ dir: '_transcodes/', file: `${s.base}_prores_hq${nth(n)}.mov` }),
            },
            frames: {
                note: '<b>EXR half (ZIP)</b>, a file per frame, in a folder of its own.',
                out: (s, n) => ({ dir: `_converted/${s.base}_exr${nth(n)}/`, file: `${s.base}.####.exr`,
                    extra: s.kind === 'seq' ? 'same names and frame numbers, gaps kept' : 'numbered from 1001' }),
            },
            subtitles: {
                note: '<b>SRT</b>, with speaker labels. Transcribed first if need be, then written beside the clip.',
                out: (s, n) => (s.sound
                    ? { dir: '', file: `${s.base}${nth(n)}.srt`, extra: 'transcribed first' }
                    : { off: 'a sequence has no sound' }),
                ai: true,
            },
            hdr: {
                note: '<b>SDR → HDR in FUK</b>: ACEScg EXR frames and an HLG master. Needs FUK running on this machine.',
                out: (s, n) => (s.exr
                    ? { off: 'EXR is HDR already' }
                    : { dir: '', file: `${s.base}_hdr${nth(n)}/${s.base}_hdr.####.exr`, extra: `+ ${s.base}_hdr${nth(n)}_hlg.mp4` }),
                fuk: true,
            },
        };
        const runs = {};
        let task = 'review', running = false, stale = false;
        const note = taskDemo.querySelector('.task-note');
        const plan = taskDemo.querySelector('.plan');
        const readout = taskDemo.querySelector('.readout');
        const runBtn = taskDemo.querySelector('.run');
        const btns = taskDemo.querySelectorAll('[data-task]');
        let rows = [];

        function draw() {
            const T = TASKS[task], n = (runs[task] || 0) + 1;
            note.innerHTML = T.note;
            plan.innerHTML = '';
            rows = SEL.map((s) => {
                const o = T.out(s, n);
                const li = el('li', o.off ? 'off' : '');
                li.appendChild(el('span', 'src', esc(s.name)));
                const out = el('span', 'out');
                if (o.off) out.textContent = `left out: ${o.off}`;
                else out.innerHTML = `<span class="dir">${esc(o.dir)}</span>${esc(o.file).replace(/ \((\d)\)/, ' <span class="new">($1)</span>')}`;
                li.appendChild(out);
                if (o.extra || o.skip) li.appendChild(el('span', 'extra', esc(o.skip || o.extra)));
                const st = el('span', 'state' + (o.skip ? ' skip' : ''));
                st.textContent = o.off ? '' : o.skip ? 'skip' : 'ready';
                li.appendChild(st);
                plan.appendChild(li);
                return { o, li, st };
            });
            const made = rows.filter((r) => !r.o.off && !r.o.skip).length;
            readout.innerHTML = `<span><b>${made}</b> to make</span>` +
                (n > 1 && task !== 'proxy' ? '<span class="ok">names taken: the new ones get (2)</span>' : '') +
                (task === 'proxy' && n > 1 ? '<span>proxies newer than their source are left alone</span>' : '') +
                '<span>nothing runs until you press Run</span>';
            runBtn.textContent = n > 1 ? 'Run again' : 'Run';
        }

        function run() {
            if (running) return;
            if (stale) { stale = false; draw(); }     // what's there now: names taken, proxies newer
            const todo = rows.filter((r) => !r.o.off && !r.o.skip);
            if (!todo.length) { readout.innerHTML = '<span>Nothing to make: every proxy is newer than its source.</span>'; return; }
            running = true;
            runBtn.disabled = true; runBtn.textContent = 'Running…';
            btns.forEach((b) => { b.disabled = true; });
            const T = TASKS[task];
            const lanes = T.fuk ? 1 : 2;                  // FUK takes one job at a time; ffmpeg tasks two
            readout.innerHTML = T.fuk ? '<span>sent to FUK: one job at a time, since they share the GPU</span>'
                : '<span>running in the background, two at a time</span><span>cancel or try again from the Transfers panel</span>';
            const t0 = performance.now();
            todo.forEach((r, i) => {
                r.dur = (1.4 + 1.4 * hash(i + task.length)) * (T.fuk ? 1.6 : T.ai ? 1.3 : 1);
                r.p = 0;
                r.st.textContent = 'waiting';
                const bar = el('div', 'bar');
                const fill = el('i', T.fuk ? 'fuk' : '');
                bar.appendChild(fill);
                r.st.appendChild(bar);
                r.fill = fill;
            });
            let lastT = t0;
            const step = (now) => {
                const dt = (now - lastT) / 1000;
                lastT = now;
                let active = 0;
                for (const r of todo) {
                    if (r.p >= 1) continue;
                    if (active >= lanes) break;
                    active++;
                    r.p = Math.min(1, r.p + dt / r.dur);
                    const pct = Math.round(r.p * 100);
                    r.st.firstChild.nodeValue = r.p >= 1 ? '✓ done' : (T.fuk ? `FUK · ${pct}%` : T.ai && r.p < 0.5 ? `transcribing ${pct}%` : `${pct}%`);
                    r.fill.style.width = pct + '%';
                    if (r.p >= 1) { r.st.classList.add('done'); r.fill.parentNode.remove(); }
                }
                if (todo.some((r) => r.p < 1)) { requestAnimationFrame(step); return; }
                running = false; stale = true;
                runs[task] = (runs[task] || 0) + 1;
                btns.forEach((b) => { b.disabled = false; });
                runBtn.disabled = false; runBtn.textContent = 'Run again';
                readout.innerHTML = `<span class="ok"><b>${todo.length}</b> made in ${((performance.now() - t0) / 1000).toFixed(1)} s (simulated)</span>` +
                    '<span>nothing overwritten</span><span>run it again to see</span>';
            };
            todo.forEach((r) => { r.st.firstChild.nodeValue = 'waiting'; });
            requestAnimationFrame(step);
        }

        btns.forEach((b) => b.addEventListener('click', () => {
            if (running) return;
            task = b.dataset.task; stale = false;
            btns.forEach((x) => x.setAttribute('aria-pressed', x === b));
            draw();
        }));
        runBtn.addEventListener('click', run);
        draw();
    }

    /* =====================================================================
       04 Search: seen, said, or both ranked together
       ===================================================================== */
    const searchDemo = document.getElementById('search-demo');
    if (searchDemo) {
        // Example results. `why`: seen, said or both; `q` the line it matched.
        const H = (name, folder, scene, seed, t, where, why, q, weak) => ({ name, folder, scene, seed, t, where, why, q, weak });
        const QUERIES = [
            {
                text: 'night exterior wet street',
                seen: [
                    H('sh010_plate.####.exr', 'assets/rain_street/plates', 'street', 1, 0.3, '1067', 'seen'),
                    H('sh040_street.####.exr', 'assets/rain_street/plates', 'street', 7, 0.6, '1033', 'seen'),
                    H('broll_rain.mp4', 'assets/stock/city', 'street', 11, 0.15, '00:12', 'seen'),
                    H('city_night_04.mov', 'assets/stock/city', 'street', 19, 0.85, '01:40', 'seen'),
                ],
                said: [
                    H('interview_A001.mov', 'shows/rain_street/interviews', 'room', 4, 0.4, '02:51', 'said',
                        'we shot the whole <mark>wet street</mark> sequence over two <mark>nights</mark>'),
                    H('interview_B002.mov', 'shows/rain_street/interviews', 'room', 9, 0.7, '00:47', 'said',
                        'after rain, after dark, the road turns into a mirror'),
                ],
                both: [0, 's0', 1, 2, 's1', 3],
            },
            {
                text: 'money problems',
                seen: [
                    H('office_insert_02.mov', 'assets/stock/office', 'room', 21, 0.2, '00:03', 'seen', null, true),
                    H('sh020_plate.####.exr', 'assets/desert/plates', 'desert', 2, 0.5, '1040', 'seen', null, true),
                ],
                said: [
                    H('interview_A001.mov', 'shows/rain_street/interviews', 'room', 4, 0.2, '01:05', 'said',
                        'the <mark>money</mark> side was always tight'),
                    H('interview_B002.mov', 'shows/rain_street/interviews', 'room', 9, 0.55, '03:12', 'said',
                        'we ran out of budget halfway through the shoot'),
                    H('producer_call.wav', 'shows/rain_street/audio', null, 6, 0, '00:22', 'said',
                        'so the <mark>problem</mark> is the overage on day three'),
                ],
                both: ['s0', 's1', 's2', 0, 1],
            },
            {
                text: 'sunset over dunes',
                seen: [
                    H('sh020_plate.####.exr', 'assets/desert/plates', 'desert', 2, 0.1, '1012', 'seen'),
                    H('dunes_drone_03.mov', 'assets/stock/desert', 'desert', 13, 0.55, '00:31', 'seen'),
                    H('sh021_plate.####.exr', 'assets/desert/plates', 'desert', 17, 0.9, '1080', 'seen'),
                    H('desert_timelapse.mov', 'assets/stock/desert', 'desert', 23, 0.3, '00:08', 'seen'),
                ],
                said: [
                    H('interview_A001.mov', 'shows/rain_street/interviews', 'room', 4, 0.8, '03:40', 'said',
                        'we waited for golden hour out on the sand'),
                ],
                both: [0, 1, 's0', 2, 3],
            },
        ];
        const thumbs = new Map();       // rendered thumbnails, kept like WTF's cache
        let q = 0, mode = 'both';
        const qEl = searchDemo.querySelector('.search-q');
        const hits = searchDemo.querySelector('.hits');
        const readout = searchDemo.querySelector('.readout');
        const chips = searchDemo.querySelectorAll('[data-q]');
        const modes = searchDemo.querySelectorAll('[data-mode]');

        function drawHits() {
            const Q = QUERIES[q];
            const list = mode === 'seen' ? Q.seen : mode === 'said' ? Q.said
                : Q.both.map((k) => (typeof k === 'number' ? Q.seen[k] : Q.said[+k.slice(1)]));
            hits.innerHTML = '';
            list.forEach((h, i) => {
                const li = el('li', 'hit' + (h.weak ? ' weak' : ''));
                li.style.animationDelay = `${i * 40}ms`;
                const { box, canvas } = thumb();
                canvas.width = 192; canvas.height = 108;
                const key = `${h.scene}:${h.seed}:${h.t}`;
                if (!h.scene) drawWave(canvas, h.seed);
                else {
                    if (!thumbs.has(key)) thumbs.set(key, render(h.scene, 192, 108, h.t, h.seed, 'aces'));
                    canvas.getContext('2d').putImageData(thumbs.get(key), 0, 0);
                }
                box.appendChild(el('span', 'where', esc(h.where)));
                li.appendChild(box);
                li.appendChild(el('div', 'hit-name', esc(h.name)));
                const sub = el('div', 'hit-sub');
                sub.appendChild(el('span', 'why ' + h.why, h.why));
                sub.appendChild(el('span', '', esc(h.folder)));
                li.appendChild(sub);
                if (h.q) li.appendChild(el('q', '', h.q));
                hits.appendChild(li);
            });
            const weak = list.filter((h) => h.weak).length;
            readout.innerHTML = `<span><b>${list.length}</b> results</span>` + (
                mode === 'both' ? '<span>seen and said, ranked together (RRF, k = 60)</span>'
                    : mode === 'seen' ? '<span>pictures only: SigLIP 2</span>' : '<span>transcripts only: exact words + meaning</span>') +
                (weak ? `<span class="warn">${weak === list.length ? 'nothing close by eye: try Said' : `${weak} weak`}</span>` : '');
        }
        chips.forEach((c) => c.addEventListener('click', () => {
            q = +c.dataset.q;
            chips.forEach((x) => x.setAttribute('aria-pressed', x === c));
            qEl.textContent = QUERIES[q].text;
            drawHits();
        }));
        modes.forEach((m) => m.addEventListener('click', () => {
            mode = m.dataset.mode;
            modes.forEach((x) => x.setAttribute('aria-pressed', x === m));
            drawHits();
        }));
        whenSeen(searchDemo, drawHits);
    }
})();
