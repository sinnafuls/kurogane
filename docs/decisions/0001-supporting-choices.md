# 0001: Supporting choices the spec leaves open

Date: 2026-12-27

- **`cn` instead of `clsx` + `tailwind-merge`.** shadcn-svelte 1.8 generates components that
  import `cn` from shadcn's own `cn` package. We keep what the generator writes.
- **No `mode-watcher`.** The generated toaster imports it to follow light and dark mode. Only
  dark exists until milestone 9, so the toaster is fixed to dark and the package is left out.
- **The API client generator is its own package** (`web/tools/api-client`). openapi-typescript 7
  needs the TypeScript 5 compiler API, which TypeScript 7 does not have.
- **The copper token is called `copper` in class names.** shadcn already uses `accent` for hover
  fills. The CSS variable is still `--accent`, as in the spec.
- **Plain HTTP is allowed only on localhost.** Session cookies are always `Secure`; browsers
  make an exception for localhost, so the panel refuses any other `http://` public address.
- **`GET /api/v1/health`** is not in the spec's endpoint list. Docker needs it to know when the
  panel is ready.
- **`time` instead of `chrono`.** chrono is unmaintained (RUSTSEC-2026-0543). `time` does not write
  RFC 3339 by default, so every timestamp field in an API type needs
  `#[serde(with = "time::serde::rfc3339")]`.
