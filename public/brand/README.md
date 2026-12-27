# Shared brand icon

`logo.svg` is the master: a ship on yellow whose sail is half brain, half circuit, chosen by the user on 2026-12-27. Colours: tile `#ffd440`, left sail `#fff1cf`, right sail `#ff8fc7`, hull `#54d6c9`, lines `#141210`. Every PNG and ICO comes from it. The configured site name remains the visible and accessible product name.

| Asset | Use |
| --- | --- |
| `logo.svg` | Master artwork |
| `logo.png` | 1024px drawing of the master, input of all exports |
| `logo-256.png`, `logo-512.png` | Login and shared navigation at 1× / 2× density |
| `logo-16.png`, `logo-32.png`, `logo.ico` | Browser icons, complete user artwork |
| `logo-180.png` | Touch icon |

After a change of `logo.svg` run, in this order:

```
node scripts/render-brand-icon.mjs     # logo.png and the two images in mobile/brand
python scripts/export-brand-icon.py    # web sizes and logo.ico, needs Pillow
npm run brand:icons                    # desktop icons
cd mobile && dart run tool/brand/apply.dart
```

The corners outside the tile stay transparent. Small sizes use the same complete artwork. The phone icon fills the whole square and has no frame, because the system cuts the corners itself.

The login mark displays at 128px on phones and 160px from the small-screen breakpoint; navigation retains its compact size.

`npm run brand:icons:check` checks all native
exports. See `desktop/icons/README.md` for native project synchronization.
