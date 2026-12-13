# Enshrouded Server Manager

![Enshrouded Server Manager banner](public/banner.png)

A desktop manager for [Enshrouded](https://enshrouded.com/) dedicated servers,
built with Tauri 2 and TanStack Start.

## Getting around

A navigation rail on the left shows the server's state as a flame (lit, kindling, out) and any
SteamCMD job in progress, from every page. **Ctrl K** opens a command palette that goes to any
page and runs the common jobs (start, stop, restart, check for updates, verify, open the server,
save or log folder, switch theme). **Ctrl B** collapses the rail, and **Ctrl S** saves the server
settings. Pages are laid out with type, spacing and hairlines rather than boxed cards; the shared
pieces are in `src/components/layout/page.tsx`.

## SteamCMD

The manager needs [SteamCMD](https://developer.valvesoftware.com/wiki/SteamCMD) to download and
update the Enshrouded server. Valve's licence doesn't allow bundling it, so on first launch the app
shows a setup screen that either downloads it from Valve into the app data folder (and keeps it
updated) or points at an existing install. It can be updated, changed or removed later under
**App settings**.

On Windows, new installs store everything in `%LOCALAPPDATA%\EnshroudedServerManager`
(existing installs with `~/.enshrouded-server-manager` keep using it): `config.json`, the
app-downloaded SteamCMD in `steamcmd\` and, unless you pick another folder, the server files.

The **Server files** page installs the Enshrouded Dedicated Server (Steam app 2278520, anonymous
login) with SteamCMD, and can check for updates, update and verify it. Point it at a folder that
already has the server and it is verified and adopted instead of downloaded again.

SteamCMD runs as a normal background process (`CREATE_NO_WINDOW`, no ConPTY) while the manager
tails SteamCMD's own `logs/console_log.txt` and `logs/bootstrap_log.txt` for real-time output.
Every job shows parsed progress (bytes, speed, %) plus the raw **live console**.

## Running the server

The **Dashboard** starts, stops and restarts the server and shows its live state: status, uptime,
players, CPU and memory (with sparklines of the current run), a 24-hour player chart, the end of
the console and the server's own settings. The **Console** page has the full live output, with
search, a notes/errors filter and the server controls. **Players** lists who's online (from the
console's join lines), the day's activity, and bans, which can be lifted there. The backend lives in
`src-tauri/src/server/runtime.rs`. It is built only on things that don't change when Enshrouded
updates:

- **Running vs. stopped** comes from the process itself. The server runs as a normal background
  process (no ConPTY) while the manager tails its live `enshrouded_server.log` file.
- **Online** means it answers Valve's server query protocol (A2S, `server/a2s.rs`) on its query
  port. The Steam game server library answers these, so player counts and readiness don't depend
  on the wording of Enshrouded's log.
- **Stopping** sends a Win32 `CTRL_BREAK_EVENT` to the server's process group, which makes it save
  the world and exit, exactly as when an admin stops it by hand. Ctrl+C isn't used because a
  process can be started with Ctrl+C disabled and pass that on to everything it launches;
  Ctrl+Break always gets through. If it hasn't exited after 3 minutes it is force-closed, and the
  UI offers that sooner.
- **Settings** for the dashboard are read from `enshrouded_server.json`. Only the fields the
  manager needs are taken (name, ip, queryPort, slotCount, save/log folders). Anything missing
  or unexpected falls back to the server's defaults.

Closing the window while the server runs asks first, then stops the server (letting it save)
before the app exits. Updating, verifying, moving or forgetting the server files is refused while
it runs. Starting is refused while SteamCMD is busy, when its query port is taken, or when a copy
of the server from the same folder is already running outside the manager. That copy can be
force-closed from the Dashboard.

Outside the Tauri window (`pnpm dev:vite`), these calls are answered by browser-only stand-ins
(`src/lib/steamcmd/mock.ts`, `src/lib/server/mock.ts`, `src/lib/server/runtime-mock.ts`). Seed
them with `?mockSteamcmd=ready|external|missing`, `?mockServer=installed|update|incomplete` and
`?mockRuntime=running|starting|stopped|crashed|external` (and `?mockSettings=missing|invalid`
for the settings editor).

Tests against the real thing are opt-in (`--ignored`):

- `cargo test -- --ignored live_install --nocapture` downloads the server.
- `cargo test -- --ignored live_server_lifecycle --nocapture` runs it from `ESM_TEST_SERVER_DIR`.
  It starts the server, checks that it answers, stops it and checks that it saved, restarts it,
  then kills it and checks that this is reported as a crash. Point it at a copy, not a world you
  care about. Give the copy an `enshrouded_server.json` with `"ip": "127.0.0.1"` so Windows
  Firewall doesn't prompt.

  A hard-linked copy saves 8 GB, but **only link the game files**. A linked file is the same file
  in both folders, so anything written to it in the copy changes the original. Leave out
  `enshrouded_server.json`, `savegame/` and `logs/`:

  ```sh
  mkdir test-server && cd server
  find . -type f ! -path './savegame/*' ! -path './logs/*' ! -name 'enshrouded_server.json*' \
    -exec cp --parents -l {} ../test-server/ \;
  ```

## Server settings

The **Server Settings** page edits `enshrouded_server.json`:

- **General:** name, player slots, server-list tags, text and voice chat, and (under Advanced)
  the query port, listen address and save/log folders.
- **World and difficulty:** the five presets, and all 38 world settings in the game's groups. Each
  has a description, the range the server accepts, its default and a reset button. Factors show
  as percentages, as in the game. Day, night and hunger times show in minutes and are written in
  the nanoseconds the server expects. The Flame level for Flame Altars in the Shroud is a whole
  number from 1 to 11.
- **Roles and bans:** passwords (show, copy, generate), the five permissions and reserved slots
  for each role, adding roles from the standard templates, and lifting bans.
- **File:** exactly which changes will be written, and the resulting file.

A few rules come from how the server behaves. They were checked against server 1.0.0.0 (Steam build
26083076): the file it writes, and the effective values it logs at start for each preset and for
out-of-range values. Before 1.0 they were checked against
[Survival Servers' tested settings reference](https://www.survivalservers.com/wiki/Enshrouded_Server_Settings).
The server's readme isn't always right: it gives `flameLevelFogRemoval` as 0–20, but the server
plays 1–11, and its sample file still shows `"randomSpawnerAmount": "Normal"`, though new files
get `"Automatic"`.

- **Unless the preset is Custom, the server ignores every world setting** and plays the preset's
  own values. The editor shows the preset's values and marks what the preset changes. Changing
  any of them switches to Custom, carrying the preset's values over so nothing else moves.
- **A misspelled word (preset, option or tag) stops the server**, so every choice is picked from
  the server's own list. Numbers can't leave the range the server clamps to.
- **Only changes are written.** The editor sends a list of changes (`src-tauri/src/server/
  settings_file.rs`), which is applied to the file as it is on disk at save time. Settings a newer
  server added, bans made in game since the page opened, and key order are all kept. The previous
  file is kept as `enshrouded_server.json.bak`. Unknown world settings and permissions are shown
  and kept.
- **The server reads the file only when it starts**, and doesn't write it when it stops. With the
  server running, the editor offers "Save and restart" (stop and save the world, write the file,
  start) as well as "Save only" (applies at the next start).
- A server that hasn't started yet has no file. The editor starts from the defaults the server
  would write, including the four standard roles with random passwords, and can create it.

## Design system

The UI is built on [shadcn/ui](https://ui.shadcn.com/) (every component is installed under
`src/components/ui`) with an Enshrouded-inspired theme defined in `src/styles.css`:

- **Dark** (default): the violet void between the spires, ember-gold actions and shroud-violet
  mist.
- **Light**: sunlit parchment with the same gold and violet, darkened to hold text.

Both themes are selectable from the header toggle (light / dark / system). Gold (`primary`) is the
affirmative action and nothing else. Status colours are semantic: `success` (healthy), `info`
(in transition), `warning` (needs attention) and `destructive` (failed), with matching `Badge`,
`Alert` and `Progress` variants. Brand colours are Tailwind utilities too: `ember`, `shroud`,
`firelight` and `stone` (e.g. `bg-ember`, `text-shroud`), plus the `shadow-stone`,
`shadow-ember` and `shadow-shroud` elevations. Headings and titles use Cinzel, UI text uses
Barlow, logs use JetBrains Mono.

Open the **Design System** page inside the app to browse every component in both themes.

### Brand assets

Sources live in `assets/brand`. One drawing can't serve both 16px and 1024px, so the icon
comes in three variants, each used for the range where it reads:

| Sizes  | Source            | Why                                                                   |
| ------ | ----------------- | --------------------------------------------------------------------- |
| 16–32  | `icon-micro.svg`  | The Flame alone on a violet tile: the tower is a smudge at this size  |
| 40–48  | `icon-simple.svg` | Two bays, no masonry: finer detail merges into a smudge               |
| 64+    | `icon.svg`        | Full detail                                                           |

`banner.svg` embeds `icon.svg`. Regenerate everything derived from them (Tauri bundle
icons incl. `.ico`/`.icns`, favicons, PWA icons, `public/banner.png`) with:

```sh
pnpm assets
```

Each size is rendered at 4x, downsampled with Lanczos, and sizes up to 64px get a light
unsharp pass so the small icons keep their edges. In the app, `LogoMark` takes the same
`variant` (`micro` / `simple` / `detailed`) for the size it's shown at.

---

The sections below come from the original project template.

This is a [Tauri 2.0](https://v2.tauri.app/) project template using [TanStack Start](https://tanstack.com/start/latest),
bootstrapped by combining [`create @tanstack/start`](https://tanstack.com/start/latest/docs/framework/react/quick-start)
and [`create tauri-app`](https://v2.tauri.app/start/create-project/).

This template uses [`pnpm`](https://pnpm.io/) as the Node.js dependency
manager, and uses [TanStack Router](https://tanstack.com/router/latest) with type-safe file-based routing.

## Template Features

- TypeScript frontend using [TanStack Start](https://tanstack.com/start/latest) with [Vite](https://vite.dev/) and [React 19](https://github.com/facebook/react)
- [TanStack Router](https://tanstack.com/router/latest) with type-safe file-based routing
- [TailwindCSS 4](https://tailwindcss.com/) as a utility-first atomic CSS framework
  - While not included by default, consider using
    [React Aria components](https://react-spectrum.adobe.com/react-aria/index.html)
    and/or [HeadlessUI components](https://headlessui.com/) for completely unstyled and
    fully accessible UI components, which integrate nicely with TailwindCSS
- [Vitest](https://vitest.dev/) for unit testing with [Testing Library](https://testing-library.com/)
- Opinionated formatting and linting already setup and enabled
  - [Biome](https://biomejs.dev/) for fast formatting, linting, and import sorting of TypeScript code
  - [clippy](https://github.com/rust-lang/rust-clippy) and
    [rustfmt](https://github.com/rust-lang/rustfmt) for Rust code
- GitHub Actions to check code formatting and linting for both TypeScript and Rust

## Getting Started

### Running development server and use Tauri window

After cloning for the first time, change your app identifier inside
`src-tauri/tauri.conf.json` to your own:

```jsonc
{
  // ...
  // The default "com.tauri.dev" will prevent you from building in release mode
  "identifier": "com.my-application-name.app",
  // ...
}
```

To develop and run the frontend in a Tauri window:

```shell
pnpm tauri dev
```

This will load the TanStack Start frontend directly in a Tauri webview window, in addition to
starting a development server on `localhost:3000`.
Press <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>I</kbd> in a Chromium based WebView (e.g. on
Windows) to open the web developer console from the Tauri window.

### Building for release

To build the TanStack Start frontend and the Tauri application for release:

```shell
pnpm tauri build
```

This doesn't need the updater's signing key. Updater artifacts are only built by the release
workflow, which adds `--config src-tauri/tauri.release.conf.json`.

### Releasing and updates

The manager updates itself with [Tauri's updater](https://v2.tauri.app/plugin/updater/). It
checks `releases/latest/download/latest.json` on this repository 15 seconds after it starts
and every six hours after that. It never installs anything without asking.

Installing an update runs in this order (`src-tauri/src/updater.rs`):

1. The new version downloads and its signature is checked while the server keeps running.
2. The server stops, which saves the world.
3. The NSIS installer takes over. On Windows that exits the manager and opens the new version.
   If the user asked for it, the server starts again then.

Nothing installs in a development build: the update downloads and is verified, then it stops.

**One-time setup**

- The repository must be **public**. The updater downloads release assets without logging in.
- The signing key pair was generated with `pnpm tauri signer generate`. The private key is at
  `~/.tauri/enshrouded-server-manager.key`, protected by a password, and is never committed.
  The public key is in `plugins.updater.pubkey` in `tauri.conf.json`. Back up the private key
  and its password: **if either is lost, installed copies can never be updated again.**
- Add two repository secrets: `TAURI_SIGNING_PRIVATE_KEY` (the contents of the key file) and
  `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`.

**Each release**

1. Bump `version` in `src-tauri/tauri.conf.json`. Users are only offered a version greater
   than the one they run.
2. Commit, then `git tag v0.2.0 && git push origin v0.2.0`. The workflow fails if the tag and
   the version differ.
3. `.github/workflows/release.yml` builds and signs the installer. It attaches the installer
   and `latest.json` to a **draft** release, with GitHub's generated notes. Those notes appear
   as "What's new" in the app.
4. Publish the draft. Until then nobody is offered the update: GitHub's "latest" skips drafts
   and pre-releases.

To try the update UI in a browser, add `?mockUpdate=available` to the dev server URL. The other
values are `badsig`, `nosize`, `norelease`, `offline` and `none`.

### Running tests

```shell
pnpm test
```

### Source structure

TanStack Start frontend source files are located in `src/` and Tauri Rust application source
files are located in `src-tauri/`. Please consult the TanStack Start and Tauri documentation
respectively for questions pertaining to either technology.

## Routing

This project uses [TanStack Router](https://tanstack.com/router) with file-based routing.
Routes are managed as files in `src/routes/`.

### Adding a Route

To add a new route, create a new file in the `./src/routes` directory.
TanStack Router will automatically generate the route configuration.

### Adding Links

Use the `Link` component from `@tanstack/react-router` for SPA navigation:

```tsx
import { Link } from "@tanstack/react-router";

<Link to="/about">About</Link>
```

### Using a Layout

The root layout is located in `src/routes/__root.tsx`. Content added to the root route
will appear in all routes. Use the `<Outlet />` component to render child routes.

More information on layouts can be found in the
[TanStack Router Layouts documentation](https://tanstack.com/router/latest/docs/framework/react/guide/outlets).

## Prerendering

TanStack Start uses prerendering to generate static HTML files at build time. This is essential for Tauri since:

1. **Tauri serves static files** - Tauri loads your frontend from the local filesystem, not from a running server
2. **No Node.js runtime** - Unlike a traditional web app, there's no backend server to handle SSR at runtime
3. **Instant loading** - Prerendered HTML loads immediately without waiting for JavaScript to hydrate

### Prerender Modes

The template supports two prerendering modes, controlled by the `USE_SSR_PRERENDER_MODE` environment variable in [vite.config.ts](vite.config.ts):

| Mode              | Env Variable           | Behavior                                                                         |
| ----------------- | ---------------------- | -------------------------------------------------------------------------------- |
| **SPA (default)** | unset, `false`, or `0` | Outputs a single `/index.html` with client-side routing to handle SPA navigation |
| **SSR Prerender** | `true` or `1`          | Crawls links and tries to generate an HTML file per route                        |

To enable SSR prerendering instead, set the environment variable before building:

```shell
USE_SSR_PRERENDER_MODE=true pnpm tauri build
```

For most Tauri apps, the default SPA mode is sufficient and simpler. Use the SSR prerendering mode if you also expect your app to be deployed as a website to allow for improved SEO on a per-route basis.

## Caveats

### `TypeError: can't access property "invoke", window.__TAURI_INTERNALS__ is undefined`

This error occurs when Tauri APIs (like `invoke`) are called outside of Tauri's webview context. When Tauri launches your app, it runs your frontend inside a native webview (WebView2 on Windows, WebKit on macOS/Linux). During initialization, Tauri injects a `__TAURI_INTERNALS__` object into the webview's global `window` variable. This object contains the IPC bridge that enables communication between your frontend and the Rust backend (including the `invoke` function).

You may encounter this error if you:

- Open the dev server URL directly in a standalone browser
- Import Tauri APIs at the module level during SSR/prerendering (Node.js context)
- Run code that accesses Tauri APIs before the webview has fully initialized

For Tauri apps, always try to develop via Tauri's webview instead of opening the URL in a browser directly. Additionally, guarded Tauri API calls or dynamic imports can be used in the frontend code to avoid this issue in SSR contexts.

## Learn More

To learn more about TanStack Start and Router, take a look at the following resources:

- [TanStack Start Documentation](https://tanstack.com/start/latest) - learn about TanStack Start features
- [TanStack Router Documentation](https://tanstack.com/router/latest) - learn about routing

And to learn more about Tauri, take a look at the following resources:

- [Tauri Documentation - Guides](https://v2.tauri.app/start/) - learn about the Tauri toolkit
