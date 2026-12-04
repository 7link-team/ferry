# Flexoki theme adapter

The `flexoki` palette uses [Flexoki](https://stephango.com/flexoki) by Steph Ango, MIT ([LICENSE](./LICENSE)).

- `flexoki.css`: the official palette file, unmodified, from [`kepano/flexoki@8d723ba`](https://github.com/kepano/flexoki/blob/8d723bac4a9ac46adfdf99d42155286977aac72a/css/flexoki.css).
- `theme.css`: maps the official UI roles from stephango.com/flexoki to Ferry's semantic variables:
  - `bg` paper/black for page, cards and popovers; `bg-2` base-50/950 for sidebar, muted and secondary surfaces.
  - `ui`, `ui-2`, `ui-3` for borders at rest, on hover and when active.
  - `tx`, `tx-2`, `tx-3` for normal, muted and faint text.
  - Accents use 600 in light and 400 in dark. Cyan (links, active states) is the primary action and selection color; red, orange and green carry error, warning and success.

Flexoki defines colors and roles only, so shape and type keep the shadcn/ui defaults (radius 0.625rem, Inter). The light primary pairing (paper on cyan-600) measures 4.43:1.
