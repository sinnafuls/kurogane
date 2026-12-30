# Branding and themes

The panel's name, logo, icon, accent and default theme. Sign-in, origin checks and the error format are in
[`auth.md`](auth.md).

| Request | Who | Success | Errors |
| --- | --- | --- | --- |
| `GET /branding` | anyone | `200` `Branding` | |
| `PATCH /admin/branding` | admins | `200` `Branding` | `422` |
| `PUT`, `DELETE /admin/branding/logo` | admins | `200` `Branding`; the body is a PNG | `422` on `logo` |
| `PUT`, `DELETE /admin/branding/icon` | admins | the same for the icon of the browser tab | `422` on `icon` |
| `GET /branding/logo`, `/branding/icon` | anyone | the PNG | `404` without one |

- A `Branding` is `{name, accent_dark, accent_light, default_theme, logo, icon}`. `logo` and `icon` are paths with the
  hash of the picture as `?v=`, or null.
- `name` is 1 to 40 characters without control or invisible characters. Null in a `PATCH` goes back to "Kurogane". It
  replaces the name in the interface, the page's title, link previews and emails. The About page keeps saying that the
  software is Kurogane, with its licence and source.
- `default_theme` is `dark`, `light` or `system`, for people who have not chosen. Each person chooses for their browser.
- `accent_dark` and `accent_light` are `#rrggbb` or null for copper. Each must have a contrast of at least 4.5 to 1 with
  every background it is used on in its theme; otherwise `422` with the ratio and the background that failed. The
  backgrounds are in one list, used by the panel and by the test of the stylesheet.
- Pictures are at most 1 MiB and 1024 by 1024 pixels, and are decoded and written anew, so that nothing else in the file
  is kept. An icon has to be square. SVG is refused, because it can hold scripts.
- The panel puts the name, the icon, the default theme and the accents into the page as it sends it, escaped, so that
  nothing flashes. Someone's own choice of theme is applied before the first paint too.

Recorded in category `admin`: `branding.update`, with `details.changed`.
