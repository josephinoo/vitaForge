# How VitaForge works

VitaForge is a native Rust app for the PlayStation Vita. It browses a homebrew catalog, installs apps, games, plugins, themes and ROMs, keeps them up to date, and can keep downloading after it is closed. This document walks through the whole system, from power-on to an installed game.

Related deep dives:
- [`background-plugin.md`](background-plugin.md): how the SceShell background plugin works, file by file
- [`install-and-background.md`](install-and-background.md): install routing, background plugin, extraction pacing
- [`crash-safe-data-and-on-demand-plugin.md`](crash-safe-data-and-on-demand-plugin.md): crash-safe data publishing, on-demand plugin loading
- [`background-downloads.md`](background-downloads.md): why the background worker is a SceShell plugin
- [`psvita-engineering-guide.md`](psvita-engineering-guide.md): Vita platform notes

---

## 1. The big picture

```mermaid
flowchart TB
    subgraph Vita["PS Vita"]
        subgraph App["VitaForge app (eboot.bin, Rust)"]
            Shell["shell/\nSDL2 + vitaGL + egui\nrender loop, input"]
            UI["app/ + app/ui/\nscreens, state, commands"]
            Data["data/\ncatalog, settings, auth, chat"]
            Install["install/\ndownload, extract, promote,\ninstalled scan, taiHEN"]
            Net["net/ + net.rs\nDNS, HTTP client"]
            Roms["roms/\nROM catalog"]
        end
        Plugin["vitaforge_bg.suprx\n(inside SceShell)\nbackground download + extract"]
        Sony["Sony services\nPromoterUtil, BGDL (SceDownload),\nAppMgr, NotificationUtil"]
        Card[("ux0: / ur0:\nmemory card")]
    end
    Server["VitaForge server\n/api/v1 (catalog, images,\nsocial, auth, chat)"]
    Mirrors["Download hosts\nGitHub, archive.org, NPS, psvt.ovh"]

    Shell <--> UI
    UI --> Data
    UI --> Install
    Data --> Net --> Server
    Install --> Net --> Mirrors
    Install --> Sony
    Install -- "job files" --> Card
    Plugin -- "reads jobs / writes state" --> Card
    Plugin --> Mirrors
    Plugin --> Sony
    Install -- "loads on demand" --> Plugin
```

| Layer | Folder | Job |
|---|---|---|
| Shell | `src/shell/` | Opens the screen (SDL2 on vitaGL), runs the frame loop, turns buttons and touch into commands, paints egui on the GPU |
| App | `src/app/`, `src/app/ui/` | All state and screens: Home, catalog grid, detail page, downloads, settings, ROMs, chat |
| Data | `src/data/` | Catalog fetch and cache, settings, login, chat, theme list |
| Install | `src/install/` | Downloads, verification, extraction, installs through Sony's promoter, installed-app scan, taiHEN plugin management, background queue |
| Network | `src/net/`, `src/net.rs` | Own DNS resolver, shared HTTP client, server fallback |
| Background engine | `src/bg_engine/` | One event-driven worker for app-side background work |
| ROMs | `src/roms/` | ROM catalog and downloads for emulators |
| Plugin | `plugin/` (C) | Runs inside SceShell: downloads and extracts while VitaForge is closed |

---

## 2. Boot sequence

```mermaid
sequenceDiagram
    participant K as Vita kernel
    participant M as main.rs
    participant T as tokio runtime
    participant A as App::new
    participant S as shell::run

    K->>M: start eboot (512 KB main stack, 192 MB newlib heap)
    M->>M: panic hook → ux0:data/vitaforge/panic.log
    M->>M: boost_clocks (CPU 444 MHz, GPU 222 MHz)
    M->>M: preload the IME module, net::init (DNS)
    M->>T: 2 workers + 3 blocking threads, priority below the UI
    T-->>M: ROM folders created in the background
    M->>A: load settings, cached catalog, installed cache
    A-->>T: fetch catalog, scan installed apps, load icons
    M->>S: SDL init, surface, controller, egui
    loop every frame (vsync, 60 Hz)
        S->>S: poll input → commands
        S->>A: tick + build UI
        S->>S: tessellate + paint on GPU
    end
```

Key points:
- **Clocks.** At start the app uses the highest clocks allowed in user mode. Behind LiveArea it drops to the defaults (`idle_clocks`) to save battery, unless an install is running.
- **Thread priority.** Network, decoding and file work run one step below the UI thread (`lower_background_priority`), so a burst of icon decodes can't steal a frame.
- **Nothing blocks the frame.** Disk and network calls go through tokio or the background engine. The render thread only reads snapshots.

---

## 3. The frame loop (`src/shell/`)

```mermaid
flowchart LR
    E[SDL events] --> I{IME open?}
    I -- yes --> K[In-app keyboard]
    I -- no --> P[Pointer mapping\ntouch + rear pad]
    E --> C[Controller / keys\n→ InputCommand]
    P --> G[egui events]
    C --> D[direct commands]
    G --> R[app.tick + build_ui]
    D --> R
    R --> T[egui tessellate]
    T --> GL[GlEguiPainter\nvitaGL + Cg shaders]
    GL --> V[vsync swap]
```

- **Vsync-paced.** Every frame is painted and vsync sets the 60 Hz rhythm. The app never sleeps in the frame loop while in the foreground.
- **Input.** `src/input.rs` maps the controller to `InputCommand`s (Confirm ✕, Back ○, directions with hold-to-repeat). Touch and the rear pad become egui pointer events (`Pointer`). SDL reports every finger twice, and the rear pad shows up as a touch device; both are filtered.
- **Text input.** The system IME needs a common-dialog update that SDL's renderer doesn't do, so VitaForge draws its **own on-screen keyboard** in egui.
- **GPU effects** (`gl_fx.rs`): an animated background with dithering, and a quarter-resolution Kawase blur for modals. They are compiled at runtime with `libshacccg`, and switched off cleanly if the module is missing.
- **Background mode.** When the user goes to LiveArea, the loop only ticks the app and pending BGDL work every 50 ms. Nothing is drawn.

---

## 4. App state and screens (`src/app/`)

`App` (in `src/app/mod.rs`) owns all state. The UI is immediate-mode (egui): each frame, `ui::build_ui` draws from the current state and returns **commands** (`AppCommand`). `App` applies them after the frame. Screens never change state directly.

```mermaid
flowchart LR
    State[App state] --> Build[build_ui]
    Build --> Cmd[Vec&lt;AppCommand&gt;]
    Cmd --> Apply[App applies commands]
    Apply --> State
    Workers[tokio / bg_engine workers] -- results via channels --> State
```

| Screen | File | What it shows |
|---|---|---|
| Home | `ui/home.rs` | A rotating featured card, pending updates, then the grid |
| Catalog grid | `ui/grid.rs` | Icon grid with pill filters (category, platform), search and sort |
| Detail | `ui/detail.rs` | Screenshots, description, requirements, ratings, comments, the Install / Update / Launch / Remove actions |
| Downloads | `ui/downloads.rs` | One list for in-app installs, Sony's BGDL entries and the background plugin queue |
| Settings | `ui/settings.rs` | Theme (20 palettes), language (5), install target, background mode, plugins, safe mode, cache, reboot |
| ROMs | `ui/roms.rs` | ROM catalog per console |
| Messages | `ui/chat.rs` | End-to-end encrypted chat |
| Sidebar / footer | `ui/sidebar.rs`, `ui/footer.rs` | Navigation, button hints drawn with icon glyphs |

Translations live in `src/app/i18n/*.ftl` (Fluent): English, Spanish, French, Italian and Portuguese.

---

## 5. Catalog (`src/data/`)

```mermaid
flowchart TD
    Start[App start] --> Cache{catalog_cache.json\non the card?}
    Cache -- yes --> Show[Show it at once]
    Start --> Ver[GET /catalog version]
    Ver --> Same{same version\nand app count?}
    Same -- yes --> Keep[Keep the cache]
    Same -- no --> Snap[Download the gzipped snapshot]
    Snap --> Save[Save cache + version] --> Show2[Swap in the new catalog]
    Ver -- offline --> Offline[Use the cache offline]
```

- **One snapshot**, not one request per app. It is versioned, so an unchanged catalog costs one small request.
- **Offline first.** A complete cache always wins over a failed network.
- **Server fallback.** Requests go to `SERVER_URL` (a CDN link) first. After a failure, they switch to `SERVER_URL_FALLBACK` (a direct IP) for the rest of the session (`api_url`, `switch_to_fallback`, `rebase_url`).
- **Sources merged by the server:** VitaDB homebrew, PS Vita / PSP / PS1 content, plugins and themes. Each `AppEntry` carries its platform, category, download URLs, sizes, digests, optional game data and plugin metadata.
- **Social** (`api.rs`): ratings, likes, comments, reports, community verification of "installs OK / works OK", and an install counter. Login uses refresh tokens (`renew_session`).

### 5.1 Icons and screenshots (`src/app/icons.rs`)

```mermaid
flowchart LR
    Need[Tile becomes visible] --> Mem{in GPU\ntexture pool?}
    Mem -- yes --> Draw[Draw]
    Mem -- no --> Disk{in disk LRU\nux0:data/vitaforge?}
    Disk -- yes --> Dec[Decode on a worker]
    Disk -- no --> Fetch[GET /images with X-Client-ID] --> Store[Save to disk LRU] --> Dec
    Dec --> Upload[Upload to GPU\nonly when the user is idle] --> Draw
```

- The disk cache is size-capped and least-recently-used (`disk_lru.rs`). Recency lives in `lru.txt`, because the Vita can't cheaply set file times.
- Image requests share the server's rate-limit bucket, so they send a client id, back off on 429 and never retry a 404 forever.
- GPU texture creation is held back while the user scrolls, so scrolling never drops frames.

---

## 6. Knowing what is installed (`src/install/installed.rs`)

```mermaid
flowchart TD
    Scan[Scan ux0/ur0/uma0:app,\npspemu/PSP/GAME, appmeta] --> Ids[Title IDs + param.sfo versions]
    Ids --> Hash[MD5 of each eboot.bin\nin small batches, with gaps]
    Hash --> Cmp{matches the\ncatalog digest?}
    Cmp -- yes --> Ok[Installed, up to date]
    Cmp -- no --> Old[Installed, update available]
    Hash --> Cache[(hashes/ + installed_cache.json)]
```

- **"Outdated" means a different MD5**, not a different version string. Ports often don't bump their version, but their eboot always changes.
- For runtime ports, the catalog's second digest refers to the **asset** file the port loads. It is checked against that file, and stamped (`stamp_aux_hash`) when data is installed in the background.
- Hashing runs in batches of 8 with short gaps, so the first scan doesn't freeze the UI. Results are cached on the card.
- The app rescans when it comes back from LiveArea and every 60 s.

---

## 7. Installing (`src/install/`)

### 7.1 Routing

```mermaid
flowchart TD
    Pick[User presses Install] --> P{platform}
    P -- "Vita NPS game" --> BGDL[Sony BGDL\nzRIF → license]
    P -- "PSP/PS1, LiveArea target" --> BGDL2[Sony BGDL\nsynthetic RIF]
    P -- "PSP/PS1, Adrenaline target" --> Conv[In-app: PKG → pkg2zip → license]
    P -- "Homebrew / port VPK" --> VPK[In-app: download → verify → extract → promote]
    VPK --> Data{has game data?}
    Data -- "background mode on" --> Q[Queue for the background plugin]
    Data -- "off / plugin unavailable" --> Inline[Download + extract in-app]
    P -- "taiHEN plugin" --> Tai[Install module + edit config.txt safely]
    P -- "Theme" --> Theme[Extract to ux0:customtheme + register in shell DB]
    P -- "ROM" --> Rom[Background plugin]
```

Details and the reasons for each route are in [`install-and-background.md`](install-and-background.md).

### 7.2 In-app download (`download.rs`)

- **Parallel ranges.** Large files are split into up to 4 parts (`adaptive_parts`, `split_ranges`). Each part goes to **its own file**, because `ux0:` can't grow a file past its end, and the parts are read back in order (`PartsReader`).
- **Resume** from what is already on the card (`plan_resume`). A `416` with a matching total means "already done".
- **Retries** with exponential backoff up to 30 s, and a 10 s stall timeout.
- **Hashing while downloading** (`HashingReader`), so a finished file is never read twice.
- **Fastest mirror.** For archive.org, several storage nodes are probed and the fastest one is used (`fastest_archive_node`).
- **Cancel** at any time (`or_cancelled`).

### 7.3 VPK install

```mermaid
sequenceDiagram
    participant A as App
    participant C as Card
    participant P as ScePromoterUtil
    A->>C: download the VPK (parallel, resumable, hashed)
    A->>A: check the digest
    A->>C: extract to a stage folder, checking every path
    A->>A: refuse a package without eboot.bin (it would replace a working app)
    A->>C: write sce_sys/package/head.bin
    A->>P: PromotePkgWithRif(stage)
    P-->>A: result → installed
    A->>C: stamp the digest for the "outdated" check
```

While an install runs, a keep-awake guard stops the Vita from sleeping and locks the PS button, because a suspend mid-transfer corrupts the download.

### 7.4 Sony's background download (`bgdl.rs`)

NPS games use the same system downloader as the PlayStation Store. VitaForge loads `libshellsvc`, resolves its exports through taiHEN, and hands SceDownload the PKG URL plus the license (a real zRIF decoded in-app, or a synthetic RIF for PSP/PS1). LiveArea then shows its usual download bubble and installs the game by itself.

### 7.5 taiHEN plugins (`src/install/tai/`)

| Piece | What it does |
|---|---|
| `config.rs` | Lossless model of `config.txt`: untouched lines come back byte for byte; disabling a plugin comments it out so it keeps its place |
| `store.rs` | Finds the `config.txt` taiHEN actually uses, and backs it up before every change |
| `verify.rs` | A new module is checked before it replaces a working one, and the old file comes back if a later step fails |
| `registry.rs` | Which plugins VitaForge installed, plus hand-installed ones it recognized ("adopted") |
| `profile.rs` | Named sets of enabled plugins, applied with the same backups |

Safe mode disables every plugin except HENkaku and can restore them all.

---

## 8. Background downloads

```mermaid
flowchart LR
    subgraph App["VitaForge (may be closed)"]
        Q[bg_jobs::enqueue]
    end
    subgraph Disk["ux0:data/vitaforge/bg/"]
        J[id.job]
        S[id.state]
        Ctl[id.ctl]
        H[heartbeat]
    end
    subgraph SceShell
        W[vitaforge_bg.suprx worker]
        N[Progress notification]
    end
    Q --> J
    App -- pause / resume / cancel --> Ctl
    W --> J
    W --> S
    W --> H
    S --> App
    W --> N
```

- **File protocol.** The app writes an immutable `<id>.job`. The plugin writes `<id>.state` atomically (tmp + rename), reads `<id>.ctl` for commands, and rewrites `heartbeat` about every 2 s.
- **On-demand loading.** The plugin is injected into SceShell when a job is queued. There is no boot entry and no reboot.
- **Downloads** use adaptive parallel keep-alive connections with pipelining. When the user is idle, resting time between operations is reduced; when the card is under contention, work slows down.
- **Extraction** is paced (`pace.c`) and runs at low priority, so the console stays responsive while a game is running.
- **Data publishing is crash-safe.** It goes through a stage folder, waits for the game to close, then commits, with redo and undo. See [`crash-safe-data-and-on-demand-plugin.md`](crash-safe-data-and-on-demand-plugin.md).
- **Native notification.** The progress bar uses SceNotificationUtil, with the game's icon (the hook makes SceShell treat the game as the notification's owner).
- **When idle, the plugin costs nothing.** It sleeps on an event flag until the app wakes it (`kick`).

---

## 9. Networking (`src/net/`, `src/net.rs`)

- **Own DNS** (`net/dns.rs`). newlib's resolver writes every answer into one shared buffer and has no deadline. VitaForge gives each lookup its own buffer, a deadline, and reuses the last good address when the DNS server doesn't answer.
- **One shared HTTP client** (`reqwest` + rustls). TLS is validated in the app.
- **Server fallback.** CDN link first, direct IP after a failure.
- **Client id.** Every API and image call carries `X-Client-ID`, so each console gets its own rate-limit bucket.

---

## 10. Background engine (`src/bg_engine/`)

Work that must not touch the frame (cache writes, prefetch, scans) goes to one event-driven worker. The design follows Zephyr RTOS work queues and the Embassy async runtime:

- one shared worker and a bounded priority queue (`JobPriority`);
- it sleeps on a kernel event flag, with no polling;
- work runs in small cooperative chunks, so memory use is predictable.

---

## 11. Data on the card

| Path | Content |
|---|---|
| `ux0:data/vitaforge/settings.json` | Settings |
| `ux0:data/vitaforge/catalog_cache.json`, `catalog_version.json` | Offline catalog |
| `ux0:data/vitaforge/installed_cache.json`, `hashes/` | Installed scan and digests |
| `ux0:data/vitaforge/` icon files + `lru.txt` | Icon and screenshot cache |
| `ux0:data/vitaforge/bg/` | Background queue, heartbeat, claims |
| `ux0:data/vitaforge/vitaforge.log`, `panic.log`, `plugin_log.txt` | Logs |
| `ux0:app/VITAFORGE/plugins/vitaforge_bg.suprx` | Background plugin (shipped in the VPK) |

---

## 12. Building and testing

| Command | What it does |
|---|---|
| `make vpk` | Builds the plugin, the fonts and the eboot, then packs `target/armv7-sony-vita-newlibeabihf/release/vitaforge.vpk` |
| `cargo +nightly vita build eboot` | Builds only the app |
| `make plugin` | Builds only `vitaforge_bg.suprx` |
| `cargo +nightly test --target aarch64-apple-darwin` | Rust tests on the computer |
| `make -C plugin test` | Plugin tests on the computer (zip, worker state machine, staging, scheduler), with ASan and UBSan |
| `make ftp` | Uploads the build to a Vita over FTP |

Notes:
- **VitaForge is Vita-only.** The host target exists just for tests.
- The eboot must be built **without** the safe flag (`vita_make_fself_flags = []`). Otherwise `ux0:bgdl` and `pspemu` can't be reached.
