# Repository Guidelines

## Project Structure & Module Organization

MonoCode includes React/Tauri desktop and native Rust/GPUI apps.

- `src/app/` composes the web UI; `src/features/` groups feature logic, UI, and tests.
- `src/integrations/harness/` contains provider adapters and protocols; `src/platform/tauri/` contains platform bridges. Keep feature-independent utilities in `src/shared/`.
- `src-tauri/` implements the Tauri backend. `crates/monocode-core/` holds UI-independent services; `crates/monocode-gpui/` implements native UI in a separate Cargo workspace.
- `host/` contains the remote host; `mobile/` is a separate Expo project.
- Assets live in `src/assets/` and `public/`; browser tests in `tests/browser/`; guides in `docs/`.

## Build, Test, and Development Commands

Use stable Rust and Node.js 20+ for Tauri, or Node.js 22+ for native development. Install and authenticate a supported provider CLI.

- `npm install` then `npm run tauri dev`: install frontend dependencies and launch Tauri.
- `npm run build`: type-check and build the web frontend.
- `npm run check`: run web tests, TypeScript checks, Rust formatting, Clippy, and Rust tests. Use `check:web` or `check:rust` for either half.
- `npm run native:dev`: launch GPUI with a separate development database; no frontend install required.
- `npm run native:build`: build the optimized native app.
- `npm run native:check`: check native scripts, formatting, Clippy, and Rust tests in the native workspace.
- `npm run test:host`: build and test the remote host.

## Coding Style & Naming Conventions

Follow surrounding code: two-space indentation, double quotes, and semicolons in TypeScript; rustfmt formatting in Rust. Use PascalCase for React components, camelCase for TypeScript functions and hooks, and snake_case for Rust functions/modules. Keep provider protocol translation separate from lifecycle adapters. Rust checks treat Clippy warnings as errors.

## Testing Guidelines

Place Vitest tests beside web code as `*.test.ts`; Rust tests use Cargo. Add regression tests for changed behavior. For transcript layout or scrolling, install browsers with `npx playwright install chromium webkit`, then run `npm run test:browser` for real-browser geometry checks.

## Commit & Pull Request Guidelines

Recent commits use short, descriptive subjects, often prefixed `Native:` or `Mobile:`. Keep PRs focused; follow `.github/pull_request_template.md` with what changed, why, validation, and UI before/after screenshots. Discuss larger changes in an issue first. Target GPUI work at `main`; new providers are currently paused, and larger Tauri-only features are deferred. Read `CONTRIBUTING.md`.

## Data & Security

Optimized native builds use installed MonoCode data: back it up with the app closed and avoid concurrent conversation edits across apps. Report vulnerabilities privately through GitHub Security Advisories; see `SECURITY.md`.

## Agent skills

### Issue tracker

Issues are tracked in GitHub Issues on `kasperhbo/monocode`, not upstream; always pass `-R kasperhbo/monocode` to `gh`. See `docs/agents/issue-tracker.md`.

### Triage labels

The five default labels: `needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`. See `docs/agents/triage-labels.md`.

### Domain docs

Single-context: one `GLOSSARY.md` and `docs/adr/` at the repo root. See `docs/agents/domain.md`.
