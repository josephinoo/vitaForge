# How the background plugin works (`vitaforge_bg.suprx`)

`vitaforge_bg.suprx` is a small C module that runs **inside SceShell**, the Vita's home screen process. SceShell never exits, so the plugin keeps downloading and extracting while VitaForge is closed and another game is running. VitaForge talks to it only through files on the memory card.

Related documents:
- [`how-vitaforge-works.md`](how-vitaforge-works.md): the whole app
- [`crash-safe-data-and-on-demand-plugin.md`](crash-safe-data-and-on-demand-plugin.md): on-demand loading and crash-safe data publishing
- [`install-and-background.md`](install-and-background.md): which installs go to the plugin and why; extraction pacing in detail
- [`background-downloads.md`](background-downloads.md): why a SceShell plugin and not a background app

---

## 1. Where it lives and how it starts

```mermaid
sequenceDiagram
    participant VF as VitaForge
    participant SH as SceShell
    participant PL as vitaforge_bg
    participant Q as ux0:data/vitaforge/bg/

    VF->>Q: write <id>.job
    VF->>VF: bg_plugin::ensure_loaded()
    alt heartbeat fresh
        VF-->>VF: already running
    else
        VF->>SH: taiLoadStartModuleForPid(SceShell, ux0:app/VITAFORGE/plugins/vitaforge_bg.suprx)
        SH->>PL: module_start
        PL->>PL: refuse if another copy is loaded
        PL->>PL: start the "vitaforge_bg" thread
        PL->>Q: heartbeat, hook marker
    end
    VF->>PL: kick (loopback /kick)
```

- The `.suprx` ships inside the VPK, in `plugins/`. Updating VitaForge updates the plugin; the copy already loaded runs until the next reboot.
- It is **loaded on demand**: there is no `config.txt` line, nothing runs at boot, and nothing needs a reboot. One load attempt per boot; see the crash-safe document.
- `module_stop` returns `SCE_KERNEL_STOP_CANCEL`: the plugin is never unloaded while SceShell runs.
- `module_start` only creates one thread. All the work happens there, so the shell's own startup is never delayed.

### 1.1 Constraints of running inside SceShell

| Constraint | Consequence |
|---|---|
| No libc (`-nostdlib`) | `compat.c` forwards the few libc symbols zlib needs to `sceClib*`; memory comes from `sceKernelAllocMemBlock` (`plat_alloc`) |
| No SceHttp / SceSsl from the shell | Own TLS 1.2 + HTTP/1.1 client on BearSSL and raw SceNet sockets (`tls_http.c`) |
| Small stack (32 KB worker thread) | Big buffers on the heap; recursive walks allocate per level |
| SceShell draws the UI | The worker runs below the shell's UI priority and off core 0; extraction is paced |
| A crash kills the home screen | Defensive code, host tests with ASan and UBSan, no unloading |

---

## 2. Source map

```mermaid
flowchart TB
    subgraph Entry
        P[plugin.c\nmodule_start, worker thread, heartbeat]
    end
    subgraph Core["Portable core (host-tested)"]
        W[worker.c\nqueue state machine]
        J[jobs.c\njob/state files]
        Z[zipx.c\nstreaming ZIP]
        ST[stage.c\ncrash-safe publish]
        S[dl_sched.c\nparallel scheduler]
        PA[pace.c\nextraction pacing]
        M[md5.c]
        B[bgproxy.c\nnative-bar bridge]
    end
    subgraph Vita["Vita-only"]
        D[dl_vita.c\ndownloads]
        T[tls_http.c\nBearSSL HTTP client]
        PX[proxy_vita.c\nloopback proxy]
        H[hook_vita.c\nExportFile hook]
        N[notify_vita.c\nnotifications + owner hook]
        V[vpk_vita.c\nVPK promote]
        PL[plat_vita.c\nOS shim]
    end
    P --> W
    W --> J & Z & ST & M & PA
    W --> D --> S & T
    W --> V
    W --> N
    PX --> B
    H --> B
    Core -.->|plat.h| PL
```

The core only touches the OS through `plat.h` and the network through `dl.h`. On the computer the same code is built with `plat_posix.c`, `dl_host.c` (file:// downloads with injected failures), `notify_host.c` and `vpk_host.c`, so the whole state machine is tested without a Vita.

| File | Role |
|---|---|
| `plugin.c` | Entry point, double-load guard, worker thread, log rotation, wake event flag |
| `worker.c` | Picks the next job, downloads, verifies, extracts, publishes, writes state, drives the notification |
| `jobs.c` / `jobs.h` | The file protocol: parse `.job`, write `.state` atomically |
| `dl_vita.c` / `dl.h` | `dl_get`: resumable downloads, parallel Range workers, archive.org accelerator |
| `dl_sched.c` | Pure scheduler for parallel ranges (window, adaptive concurrency, hedging) |
| `tls_http.c` | BearSSL TLS 1.2 (ECDSA, RSA, ChaCha20, AES-GCM, SNI) + HTTP/1.1, keep-alive, redirects, `Content-Range` validation |
| `zipx.c` | Streaming ZIP extractor: ZIP64, stored + deflate, path checks, space check, bounded memory |
| `stage.c` | `stage_merge` / `stage_rmtree`: shadow-copy publish with undo |
| `pace.c` | Adaptive rest between extraction slices |
| `vpk_vita.c` | Extracts a VPK, builds `head.bin`, promotes with PromoterUtil |
| `notify_vita.c` | Toasts, progress notification, cancel button, icon owner hook |
| `proxy_vita.c`, `hook_vita.c`, `bgproxy.c` | Bridge to Sony's download bar (section 6) |
| `md5.c` | MD5 for verification while downloading |
| `plat_vita.c` / `plat_posix.c` | OS shim: files, folders, time, priority, memory, sync, running apps |

---

## 3. The queue protocol

Everything lives in `ux0:data/vitaforge/bg/`:

| File | Written by | Content |
|---|---|---|
| `<id>.job` | VitaForge, once | `url`, `dest`, `extract_to`, `name`, `md5`, `kind` (`data` / `vpk` / `vpk_only`), `size`, `overwrite`, `bgdl`, `created`, `title_id` |
| `<id>.state` | plugin (tmp + rename) | `status`, `downloaded`, `total`, `extract_done`, `extract_total`, `updated`, `error` |
| `<id>.ctl` | VitaForge | `pause`, `resume` or `cancel` |
| `<id>.png` | VitaForge | Icon for that job's notification |
| `heartbeat` | plugin, every ~2 s | Unix time; VitaForge treats the plugin as alive while it is fresh |
| `hook` | plugin | Present once the proxy and the ExportFile hook are up |
| `strings.txt` | VitaForge | Notification words in the app's language |
| `claim-<pid>-<boot>` | VitaForge | One load attempt per boot |

- **Ids are increasing hex timestamps.** The worker sorts them (shorter first, then by text), so jobs run in the order they were queued: a game's data always runs after its VPK.
- **All writes are atomic** (tmp + rename), so a reader never sees half a file.
- Finished jobs are remembered in a small ring so their files aren't read again on every pass.

---

## 4. The worker loop

```mermaid
flowchart TD
    Start([thread start]) --> Init[mkdir queue, rotate logs,\nCPU affinity off core 0,\nnotify_init, proxy + hook]
    Init --> Loop{{loop}}
    Loop --> HB[write heartbeat]
    HB --> Tick[worker_tick: scan queue, oldest first]
    Tick --> Has{a runnable job?}
    Has -- yes --> Run[run the job to its end,\npause or cancel] --> Loop
    Has -- no --> Sleep[wait on event flag\nkick or 5 min timeout] --> Loop
```

When idle, the plugin does **no polling**. It sleeps on a kernel event flag and wakes when VitaForge sends `/kick` to the loopback proxy, or after 5 minutes as a safety net.

### 4.1 One job

```mermaid
stateDiagram-v2
    [*] --> queued
    queued --> downloading
    downloading --> downloading: network error → backoff 4/8/16/32/60 s\n(progress resets the budget)
    downloading --> failed: HTTP error, disk full, 5 tries without progress
    downloading --> verifying: .part → dest + sync
    verifying --> failed: md5 mismatch (file deleted)
    verifying --> extracting: kind = data
    verifying --> installing: kind = vpk
    verifying --> completed: kind = vpk_only (ROM, PKG)
    extracting --> committing: stage ready, game closed
    committing --> completed: merged into place
    installing --> completed: promoted
    downloading --> paused: ctl pause / notification button
    extracting --> paused
    paused --> downloading: ctl resume
    downloading --> cancelled: ctl cancel (.part deleted)
    completed --> [*]
```

- **Resume after a restart.** The state on the card is the truth. If the file is already fully downloaded (a crash between the rename and the state write), the download is skipped. If the state is `committing`, only the move is redone.
- **Pause** is reversible. The cancel button on the native notification **pauses** instead of cancelling, so a mistaken tap loses nothing.
- **Errors** reach the app through `state.error` in plain words ("Server refused the download (HTTP 404)", "md5 mismatch: download is corrupt"), plus a toast.

---

## 5. Downloading (`dl_vita.c`, `dl_sched.c`, `tls_http.c`)

### 5.1 Transport

`tls_http.c` is a complete HTTPS client that doesn't depend on any Sony network library:
- BearSSL TLS 1.2 with SNI, works with GitHub, archive.org, Cloudflare and S3; plain HTTP too (used for archive.org storage nodes when an MD5 is available to verify the result);
- HTTP/1.1 keep-alive, redirects, chunked bodies;
- resume with `Range: bytes=N-`. A `206` whose `Content-Range` doesn't match the request exactly is rejected, because splicing the wrong bytes would corrupt the file.

### 5.2 Parallel ranges

```mermaid
flowchart LR
    subgraph Net["1..3 TLS workers (keep-alive)"]
        W1[worker 1\n2 pipelined requests]
        W2[worker 2\n2 pipelined requests]
        W3[worker 3\n2 pipelined requests]
    end
    S[dl_sched\nsliding window of chunks] --> W1 & W2 & W3
    W1 & W2 & W3 --> Buf[chunk buffers]
    Buf --> Disk[one writer, in order\n→ .part file + live MD5]
```

The scheduler is pure C, tested on the computer, and combines three published ideas:

| Idea | Source | In the plugin |
|---|---|---|
| Decoupled N-network / 1-disk sliding window | Swargo et al., SC '25 | Network workers fill chunks; one writer appends them in order, so the file grows sequentially (`ux0:` can't write past the end) |
| Online adaptive concurrency | Falcon, Arifuzzaman et al., IEEE TPDS '23 | Starts at 2 workers, probes 3, keeps it only for a gain above 15%, re-probes later |
| Work-conserving straggler hedging | LÆDGE, Primorac et al., USENIX NSDI '21 | A chunk stuck on a slow connection is fetched again by an idle worker; the first copy wins |

On top of that:
- **Pipelining.** Each worker keeps 2 Range requests in flight, which removes the round-trip wait between chunks (it took 67% of the time before). It switches itself off after 3 lost responses in a row, for servers that don't support it.
- **archive.org accelerator.** 4 parallel 128 KB blocks, forwarded in order; a failed block continues on one connection from the exact byte.
- **Live MD5.** Bytes are hashed as they are written, so a finished file isn't read again. After a resume, the file is hashed in full with 128 KB reads.
- **Keep-awake.** Every progress update ticks the power manager. Sleeping with the screen off used to kill the socket mid-download.

---

## 6. Bridge to Sony's download bar

Some jobs show up in LiveArea's own download list. That system downloader (SceDownload) only fetches from an HTTP URL and then "exports" the file as a photo. The plugin makes it carry any file:

```mermaid
sequenceDiagram
    participant VF as VitaForge
    participant SD as SceDownload (LiveArea bar)
    participant PX as proxy_vita (127.0.0.1:19851)
    participant NET as Real server
    participant HK as hook_vita (ExportFile)
    participant W as worker

    VF->>PX: job <id> with the real URL (bgdl=1)
    VF->>SD: download http://127.0.0.1:19851/dl/<id>.jpg
    SD->>PX: GET /dl/<id>.jpg (Range)
    PX->>NET: GET real URL (HTTPS, redirects)
    NET-->>PX: bytes
    PX-->>SD: relayed bytes
    SD->>HK: ExportFile(<id>.jpg) at 100%
    HK->>HK: bg_claim: is it one of ours?
    HK->>W: move the file to the job's dest, report success
    W->>W: dest exists → verify → extract → publish
```

- The proxy answers `HEAD` and Range requests, and handles several connections at once (VPK and data, plus probes).
- Without the hook, SceShell's photo export fails at 100% because the file is a ZIP. The hook moves it to the job's destination and returns success. Hook offsets are known per SceShell module NID (firmware 3.60 to 3.73); on an unknown firmware the hook is skipped instead of guessed.
- **Mirror mode** (`bgdl=2`): the plugin downloads the real file itself, and SceDownload only gets a 1 MB stand-in paced to the real progress. This keeps a LiveArea progress bar without SceDownload's ~166 KB/s ingest limit. A reserve of bytes is trickled at 32 bytes/s so the card doesn't time out while the real download waits.
- After sleep and resume, the listening socket can break for good, so the proxy rebuilds it on any error.

---

## 7. Extraction (`zipx.c`, `pace.c`)

```mermaid
flowchart LR
    A[Pass 1: read the central directory] --> B{every name safe?\nenough free space?}
    B -- no --> F[fail before writing anything]
    B -- yes --> C[Pass 2: stream each entry\nstored / deflate, CRC check]
    C --> D[slice of work]
    D --> E[pace: rest based on card latency\nand whether the user is idle]
    E --> C
```

- **Two passes.** The first validates every name (no `..`, no absolute paths, no drive letters, no backslashes) and adds up the size against the free space. Nothing is written if anything is wrong.
- **Streaming**, ZIP64, stored and deflate, with a bounded memory footprint.
- **Fewer card operations.** On `ux0:`, each create or rename in a big folder walks the whole folder. Data jobs write straight to the final names inside a fresh stage folder (no temporary name plus rename per file), and recently created parent folders are remembered so each file skips `mkdir`.
- **Pacing** (`pace.c`, inspired by MS Manners and TCP Nice): the plugin measures its own open/close latency. When it rises above the baseline, SceShell or a game is using the card, so the worker rests longer (up to 8x). When the user is idle, it rests less (down to 0.25x). The baseline follows slow growth as a folder fills up, so a large folder isn't mistaken for contention.
- **Priority.** Extraction runs below SceShell's UI priority with low I/O priority, and the previous priority is restored on every way out.

### 7.1 Publishing data

Data is extracted into `<extract_to>/.vfstage_<id>`, the worker waits for the game to close, then commits and merges with an undo folder. A power cut at any point either discards the stage or finishes the move. Full design: [`crash-safe-data-and-on-demand-plugin.md`](crash-safe-data-and-on-demand-plugin.md).

### 7.2 VPKs (`vpk_vita.c`)

1. Extract into the plugin's VPK stage.
2. Refuse a package without `eboot.bin`: it would replace a working app.
3. Build `sce_sys/package/head.bin` from a template and the package's title id.
4. If the app isn't running but AppMgr still holds its record, release it.
5. `scePromoterUtilityPromotePkgWithRif`, falling back to `PromotePkg`, then poll the promoter every 250 ms until it's done.

---

## 8. Notifications (`notify_vita.c`)

| Kind | When |
|---|---|
| **Progress notification** (SceNotificationUtil) | While a job runs: `Downloading 1.2 GB / 3.4 GB (35%) · 4 min`, updated at most once a second |
| **Cancel button** | The notification's button asks "Pause download?" and pauses the job |
| **Toast** | The result, when no progress notification is up |

- **The game's icon.** A notification normally shows its owner's bubble, and SceShell (no app) has none. Right after each notification begins, the plugin briefly hooks `sceAppMgrGetStatusByAppId` so SceShell sees the game (once installed) or VitaForge as the owner. A VPK and its data share one notification.
- **Language.** All words come from `strings.txt`, written by VitaForge in the user's language, with English as the fallback.
- **Time left** is a smoothed rate per phase, reset when the phase changes; no guess is shown in the first 3 seconds.

---

## 9. Cost when idle

When the queue is empty, the plugin:
- sleeps on an event flag (no timers, no polling);
- holds no keep-awake;
- keeps only its listening socket and the hook.

The heartbeat is written once per pass. Logs (`plugin_log.txt`, `bg/worker.log`) are capped at 256 KB.

---

## 10. Building and testing

```
make plugin            # builds target/plugin/vitaforge_bg.suprx and copies it to static/plugins/
make -C plugin test    # host tests (ASan + UBSan)
make vpk               # full VPK, plugin included
```

Host tests:

| Suite | Covers |
|---|---|
| `test/unit.c` | MD5, ZIP name checks, time-left format, pacing, scheduler (window, Falcon, hedging), job file round-trips, staging merge/undo/redo |
| `test/run.py` | ZIP extractor: stored, deflate, ZIP64, traversal attempts, CRC errors, low space, resume |
| `test/worker.py` | Worker state machine: order, retries, pause, resume, cancel, partial resume, crash recovery, native-bar jobs, priority restore, publishing, game-open wait |
| `test/bgproxy.c` | Proxy request parsing, Range replies, mirror pacing, claiming exported files |

The `plugin_log.txt` file in `ux0:data/vitaforge/` records each step on the Vita (load, download tries, rates, extraction timings, promoter results).
