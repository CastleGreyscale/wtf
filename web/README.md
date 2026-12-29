# WTF website

Static landing page for wtf-ai.io. It's built from fuk-ai.io (`../fuk/web`) and
dammit-ai.io (`../dammit/web`) with the same structure, spacing and type. Its colours come
from cuss's `docs/cuss_colors.md`: the shared neutral greys and WTF's orange (brand
`#F7772B` for fills, UI accent `#FB923C` for text on dark). There's no build step and
nothing to install.

The pictures (`images/` and `media/`) aren't in git: they live on the site itself. A fresh
clone needs both folders copied from there before the page looks right.

```bash
python3 -m http.server -d web 8080    # then open http://127.0.0.1:8080
```

| File | What |
|---|---|
| `index.html` | The page. Canonical, `og:url` and `og:image` assume `https://wtf-ai.io/`. |
| `css/header.css` | Header, nav and the **Sisters** menu (FUK and DAMMIT; add new siblings as more `.sister` entries). |
| `css/landing.css` | Everything else. Tokens are at the top. |
| `js/landing.js` | Reveal-on-scroll, copy buttons, sisters menu, the five demos, and `tieTail`, which keeps the last line of a text block from being one or two words. |
| `media/` | The shots in the demos (see below). |
| `images/` | `wtf_wordmark.svg` (header and footer), `wtf_mark.svg` (same as `favicon.svg`), `og_img.png` (1200×630 link preview), `sisters/` (FUK's, DAMMIT's and the CUSS marks, copied from the CUSS site's `web/images/`). |

## The logo

The wordmark is set in Flexible (H200 W200), a MyFonts font. Its desktop licence allows
logos, but type sent to other people must be pixels or static outlines, never the font
itself. So `wtf_wordmark.svg` and `wtf_mark.svg` are outlines: they came from the PDF in
the VectorCraft master (`assets/branding/cuss/wtf.vectorcraft`), turned into paths with
`pdftocairo -svg`, and filled with the brand orange. Don't put the font on the site. To change
the logo, export it again from VectorCraft the same way.

`wtf_mark.svg` follows DAMMIT's mark, like every CUSS app mark: the letters in the brand
orange on near-black with 12% of the orange mixed in (`#26170E`). The CUSS site's
`web/images/apps/` holds all four; copy from there.

## The demos

The shots in `media/` were made in FUK (3.2 MB, loaded only when a demo needs them):

| Files | What |
|---|---|
| `sh010`, `sh020`, `sh030`, `interview` `.webp` | A 480 px poster per clip, for the hero (some are in the search too). |
| `*_scrub.webp` | The same clip's 20 hover samples, a 5 × 4 sheet of 320 px tiles. |
| `sh040/1001–1124.webp` | The viewer's frames, 640×360. 1041 and 1042 are left out on purpose. |
| the rest | Pictures for the "cigarette" search, up to 400×300. |

The other pictures (the dunes, the second interview) are drawn by `js/landing.js` as
scene-linear "plates" and shown through an ACES 1.0 SDR look: Stephen Hill's fit of the RRT
and sRGB ODT (MIT licence, from his BakingLab). It's close to OCIO's transform but not identical,
and the page says so. The viewer's frames are SDR, so the ACES view shows them as they are;
the other two views undo the fit to get linear values first.

- **Hero, the browser:** the same folder in "Any file manager" (667 rows, two frames
  missing somewhere) and in WTF (6 items). Hover-scrub makes each clip's 20 samples only on
  hover, as WTF does (here, by loading the clip's sheet). Clicking an item shows its header.
- **Browse:** the sequence's frame strip with its gap, and what Copy path (`####`, `%04d`,
  `$F4`), Copy for Nuke and Pull to project give. The Nuke text follows `wtf-core/src/nuke.rs`.
- **View:** a real RAM cache. It loads `media/sh040`, starts once a second is in, fills from the playhead (green on the scrub bar) and plays
  from it with J/K/L. A frame that isn't in yet is dropped, and frames 1041–1042 are
  missing (red). The fill rate shown is measured in the visitor's browser.
- **Tasks:** output names as `ui/src/mock.js` and `tasks/ffmpeg.rs` make them (`_transcodes/`,
  `Proxy/`, `_converted/`, `(2)` on a taken name, newer proxies left alone). The runs are
  simulated and the page says so.
- **Search:** static example rows for Seen, Said and Seen+said. The interview's cigarette line is
  really what the clip says, at that time. Ranking is RRF with k = 60, as
  in `ai/wtf_ai/said.py`.

If WTF's names, keys or numbers change, change them here too. The measured numbers
(160+ fps for 4K H.264, ~110 for ProRes from a share, 20 hover samples) come from the README.
