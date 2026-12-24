# Development Commands

## Dev
- `npm run dev` — Vite frontend dev server only
- `npm run tauri dev` — Full Tauri dev mode (Rust + frontend)

## Build
- `npm run build` — Frontend build
- `npm run tauri build` — Complete app bundle

## Testing
- `npm test` — Vitest once
- `npm run test:watch` — Vitest watch mode

## Type Checking
- `npm run typecheck` — TypeScript (no emit)
- `cd src-tauri && cargo check` — Rust type checking

## Cargo outside a full build (CI, fresh clone)
- Needs `src-tauri/remote-dist/` (`npm run build:remote`, rust-embed), an existing `dist/` (`generate_context!` frontendDist) and `src-tauri/binaries/ffmpeg-<host triple>` (tauri-build checks externalBin; an empty file is enough). PR CI does this in `.github/actions/setup-rust-crate`.
- `cargo test` can't link on Linux: rquest's static BoringSSL `libcrypto.a` shadows the system OpenSSL that bundled SQLCipher links (undefined `EVP_MAC_*`). Rust tests run on macOS (CommonCrypto); Linux only runs check + clippy.
- `[lints.rust] warnings = "deny"`: code used only on macOS/Windows must be `#[cfg]`-gated or Linux check fails on dead code.

## Key Config Files
- `tauri.conf.json` — Tauri app config, bundling, sidecar
- `vite.config.ts` / `vitest.config.ts` — frontend build/test config
- `eslint.config.js` — linting
- `commitlint.config.mjs` — commit message format
- `components.json` — shadcn/ui config
- `BINARY_VERSIONS.md` — sidecar binary versions
