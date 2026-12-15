# Install routing, background downloads and extraction pacing

This document describes how VitaForge decides where each install runs, how the
SceShell background plugin downloads and extracts without freezing the console,
and the startup/Home behaviour that goes with it. It also records why each
choice was made, so later changes don't undo a fix by accident.

Status: host tests pass (`cargo +nightly test --target aarch64-apple-darwin`,
`make -C plugin test`). Items marked **untested on hardware** still need a run
on a PS Vita.

---

## 1. Install routing

`src/install/mod.rs` → `run()` dispatches on `entry.platform`.

| Content | Route | Where in code |
|---|---|---|
| PS Vita NPS game (PKG) | Sony's LiveArea background download (BGDL). The zRIF is decoded to the license and the system downloads, licenses and installs it. | `run_nps_vita` → `queue_bgdl_vita` |
| PSP / PS1 NPS, target **LiveArea** | Sony's BGDL with a synthetic (fake) RIF built from the Content ID; needs NoPspEmuDrm. | `run_psp` → `queue_bgdl_psp` |
| PSP / PS1 NPS, target **Adrenaline** | Always **in-app**: download the PKG, convert it with pkg2zip, write the license. | `run_psp` → `install_pbp_pkg` |
| Homebrew / port VPK | Always **in-app** (download → extract → digest check → promoter). | `run_vita` |
| Game data of a port | **Background plugin**, queued only *after* the VPK is promoted. Falls back to in-app if the plugin can't take it. | `run_vita` → `try_queue_bg_data` |
| ROMs | Background plugin. | `src/roms/mod.rs` → `try_queue_native_bg_rom` |
| Themes, tai plugins | In-app. | `theme::run`, `run_plugin` |

The target (LiveArea / Adrenaline) is the existing Settings option `psp_install_target`.

### Why

- **PSP/PS1 never go through our plugin.** The plugin only downloads the raw PKG;
  the step that makes the game boot is the license, which Sony's BGDL applies
  when we pass it the RIF, or which the app writes itself for Adrenaline. A
  plugin-downloaded PKG didn't boot. This matches PSVitaAlive
  (`docs/PSP_PS1_INSTALL_FLOW.md`, `pkg_bgdl_installer.hpp`): LiveArea uses the
  system handoff, Adrenaline downloads and converts in the app.
- **VPKs always install in the app.** They are small and finish at once, and the
  app's install path has every safety check (digest, `SELF_KEY_FILES` so a
  broken package never replaces a working app, promoter result check).
- **Data goes to the background after the promote.** A failed VPK can therefore
  never leave new game data next to the old app. This holds by construction,
  not through a lock between jobs.
- **Data inside the app folder** (`ux0:app/<TITLEID>/…`, `defer`): the asset
  digest (`aux_hash.vdb`) is stamped before queueing, so the outdated badge
  keeps working (see `stamp_aux_hash`).
- **Fallback:** if `try_queue_bg_data` returns `false` (background mode off,
  plugin not alive, unknown ZIP size), the data downloads and extracts in-app
  (`fetch_data` + `extract_after_promote`), so a game is never left without data.
- "Update all" still skips data that is already on the card (`update_skips_data`).

Background downloads are switched on by `BG_DOWNLOADS_AVAILABLE = true` in
`src/data/settings.rs`; setting it to `false` hides the option and forces every
install in-app.

---

## 2. Background plugin (`plugin/`)

The plugin runs inside SceShell (see `docs/background-downloads.md` for why).
VitaForge writes jobs to `ux0:data/vitaforge/bg/`, and the plugin downloads,
verifies and extracts them.

### 2.1 Download resume safety (`plugin/tls_http.c`)

When a download resumes, the plugin asks for `Range: bytes=N-`. A `206` reply
whose `Content-Range` doesn't match the request exactly (start, end, total, and
`Content-Length` when sent) is now rejected (`validate_content_range`, ported
from PSVitaHub 1.4.0). Before this change, those bytes were spliced into the
file and corrupted it. Only `206` replies are validated. A `200` to a request
from byte 0 is still accepted, because some servers ignore Range at the start of
a file.

TLS certificates are still not validated in the plugin. PSVitaHub's plugin
doesn't validate them either; its `roots.pem` is used only by its app.
VitaForge's app validates through rustls.

### 2.2 Time left in the progress notification (`plugin/worker.c`)

`note()` updates the SceShell notification at most once a second. It now adds
the time left, for example `Downloading 120 MB / 1.5 GB (8%) · 12 min`:

- **Speed:** smoothed over samples at least 0.5 s apart (`E.rate`,
  `rate = (3·rate + sample) / 4`).
- **Reset:** when the phase changes (download → extract), when progress goes
  backwards, and at the start of every job.
- **Hidden:** during the first 3 s (TLS setup and the ZIP index pass), and while
  the speed is 0.
- **Format:** `jobs_fmt_eta()` in `plugin/jobs.c` gives `45 s`, `12 min` under
  100 min, or `2 h`, always rounded up.

LiveArea BGDL downloads (NPS Vita, PSP/PS1 on LiveArea) show Sony's own
notification, which we don't control.

### 2.2b Adaptive parallel keep-alive downloads (`plugin/dl_sched.c`, `plugin/dl_vita.c`, `plugin/tls_http.c`)

**Problem.** A single TCP flow over PS Vita's 2.4 GHz Wi-Fi (`SceNet`) to high-RTT
nodes such as `dn*.archive.org` (~120 ms RTT from Europe) collapses to ~20–45 KB/s
under light wireless loss or per-socket shaping. The earlier `dl_stream_ia` opened
4 fresh TLS connections per 128 KB block with a per-round barrier, starving the
pipeline and hanging on stragglers.

**Design.** For Range-capable files `>= 4 MiB`, `dl_get` runs a decoupled
keep-alive pipeline grounded in recent transfer-optimization literature:

- **Falcon** (Arifuzzaman, Bockelman, Basney & Arslan, *IEEE TPDS '23* / *SC '21*):
  online concurrency controller (`1..3` workers, starting at `2`) that probes up
  every 10 s / 30 s and keeps the extra stream only when aggregate throughput
  rises by `> 15%`, avoiding self-inflicted Wi-Fi contention.
- **AutoMDT** (Swargo, Arslan & Arifuzzaman, *SC '25 / INDIS*): decouples network
  concurrency (`1..3` persistent-TLS `Connection: keep-alive` readers) from disk
  I/O (**1 sequential writer** into the single `.part` file through a bounded
  `4 × 128 KiB` sliding window), respecting `ux0:`'s no-sparse-seek limit with
  zero extra disk space, contiguous resume, and live MD5.
- **LÆDGE** (Primorac, Argyraki & Bugnion, *USENIX NSDI '21*): work-conserving
  straggler hedging — only when a worker would sit idle because `next_write` has
  blocked the window for `>= 6 s` does it hedge `next_write` into a dedicated
  fifth buffer, aborting the losing socket via `sceNetSocketAbort`.

Small files (`< 4 MiB`), servers without `206` support, or SceShell allocation
failures fall back transparently to the single-stream `dl_get` loop.

### 2.3 Extraction without freezing the console (`plugin/pace.c`)

**Problem.** ZIPs with thousands of files in one folder (e.g. 3,215 files)
froze the whole Vita. On exFAT, creating a file walks the whole directory, so
filling a folder costs O(N²). The Linux exFAT patches of 2026 measured
20,000 creates going from 589 s to 5 s once that walk was avoided. These
operations run in the kernel, so SceShell's own card reads (icons, LiveArea)
queue behind them, and no thread priority reaches that queue. We can't patch
Sony's exFAT driver; we can only choose *when* to pay that cost.

**What was already in place:** extraction at the lowest user priority
(`PLAT_PRIO_EXTRACT = 0xBF`), low SceIo priority, a yield on every callback,
direct writes (one card operation per file instead of `.vfpart` + rename), a
single inflater per ZIP, the notification at most once a second and progress
state saves at most every 2 s (status changes are saved at once).

**Fewer card operations (2026-12-11).** Each one queues ahead of SceShell's own
reads, so these were removed without touching priorities, pacing or slice size:

- `zipx_top_names` (the folder list written after a data ZIP) reads the index
  through the same 64 KB windows as the extraction: a few reads instead of two
  tiny ones per entry. `plugin/test/unit.c` counts them.
- A state save removes the old file before the rename (ux0's rename never
  replaces), so the failed rename + stat are gone.
- The md5 re-check of a resumed download reads 128 KB at a time with a 4 ms rest
  per block (was 16 KB + 1 ms).
- The responsiveness probe wakes every 50 ms (was 10 ms) and the 10 s perf
  window is written to `worker.log` in one open/write/close (`plat_log_hold`).
- `plat_mkdir_p` tries one `sceIoMkdir` of the whole path first and only walks
  the levels if that fails. **Untested on hardware:** it assumes "already exists"
  is `0x80010011`, as for `sceIoOpen`; any other code falls back to the walk.

**Adaptive pacing.** After each slice, `ex_cb` sleeps for
`pace_rest_ms(...)`. The design follows these papers:

- MS Manners (Douceur & Bolosky, SOSP '99): back off when your own operations
  slow down.
- Latency-aware throttling for mobile flash I/O stacks.
- TCP Nice (OSDI '02): back off hard, recover slowly.
- FastTrack (ATC '18) and ZMS (ATC '24): yield to the foreground and use idle time.

How it works:

- **Per-file cost.** For each slice it computes the open/close time per file
  created (deltas of `zipx_meta_us` / `zipx_files`).
- **Baseline.** The baseline drops at once to a lower value and rises slowly
  (`base += (per − base) / 32`). A folder that fills up and gets slower on its
  own is therefore not read as contention.
- **Contention** (per-file cost > 2 × baseline): someone else is using the
  card, so the rest multiplier `k` doubles, up to 8×.
- **No contention:** `k` drops by 25 %.
- **User idle** (no button or stick change for 5 s, `plat_user_idle_ms()` using
  `sceCtrlPeekBufferPositive`): `k` may drop to 0.25×, so extraction runs faster.
- **User active:** `k` never goes below 1×.
- **Rest:** `rest = clamp(k × max(slice_ms, 2 × open/close_ms), floor, 1000 ms)`.
  The floor is 4 ms for data and 8 ms for VPKs. Cancel waits at most 1 s.
- **If the pad can't be read:** the user counts as active. That is the
  conservative case, no worse than the previous fixed rule.

Every 10 s the perf log in `ux0:data/vitaforge/bg/worker.log` now also records
`perf ex pace k x256`, `perf ex pace base us` and `perf ex idle slices`, next to
the existing probe numbers (`probe late/stat max`, `max open/close`).

The thresholds (2×, 8×, 25 %, 5 s, 1 s) are our own starting values, not values
taken from the papers. **Untested on hardware:** tune them from `worker.log`.

**Not done on purpose:** PSVitaHub 1.4.0 stages every extracted file
(`.psvh-part` / `.psvh-previous`) so it can roll back a failed reinstall. That
costs 3–4 card operations per file, the ~850 ms/file we removed on
2026-12-08, and with thousands of paths it doesn't fit in SceShell's memory.
Its extractor also never yields and runs at default priority.

---

## 3. Startup and Home

- **One scan at startup.** The loading screen ("Checking installed apps…")
  waits for the first installed/updates scan (`hold_for_scan`, 15 s cap).
- **When it scans again:** only when the app returns from LiveArea (foreground
  event in `src/shell/mod.rs`) and after install, uninstall or "Update all".
  Switching tabs never rescans.
- **Free space** (`sysinfo::storage`): cached with no time limit and refreshed
  only by `storage_fresh("ux0:")` at the end of each installed scan, which runs
  off the UI thread. Previously a 15 s TTL called `sceAppMgrGetDevInfo` on the
  UI thread and stalled the frame when coming back to Home. Free-space checks
  before an install always read the live value (`storage_fresh`).
- **Updatable count** (`App::updatable_count`): cached by
  `InstalledIndex::generation()`, which moves on every scan publish even when
  the totals stay equal, instead of by the installed/outdated totals.

---

## 4. Translations

The detail page crashed with `missing ftl id: detail-title-id` after a rebase
took master's `.ftl` files. That rebase dropped ten ids the branch still used:
`detail-title-id`, `battery-*`, `bgp-*` and `catalog-offline*`. They are
restored in all five languages. The new test
`every_literal_id_in_the_code_exists` (`src/app/i18n.rs`) scans `src/` for
`tr("…")` / `tr_args("…")` and fails if an id is missing from `en-US.ftl`.

---

## 5. Rebase of `feat/performance` onto `master` (2026-12-11)

`feat/performance` was rebased commit by commit onto `master`
(13a34f0, "Version Detect and update #53"). The backup is in
`backup/feat-performance`.

- **Conflict rule:** in `src/`, master's side; in `plugin/` and
  `static/plugins/`, the branch's side.
- **Restored afterwards:** whole-file resolution dropped branch code that other
  commits still used, and it was brought back: game-data tracking and removal
  (`DATA_DIRS`, `record_data_dirs`, `remove_game_data`), `REBOOT_PENDING`,
  `tai_notice_error` / `notice_pill`, `RomsView::entries_gen` and
  `downloads::render`.
- **NEON** stays on for the whole build (`vendor/simd-adler32` patch).

---

## 6. How to verify

```sh
cargo +nightly test --target aarch64-apple-darwin   # app (266 tests)
make -C plugin test                                  # plugin: zipx, jobs, pace, eta, worker
make vpk                                             # rebuilds the plugin, then the VPK
```

On the Vita, after installing the VPK **reboot**, because the plugin loads only
at boot:

1. **Port with data:** the VPK installs in the app; the data appears in
   Downloads and in the notification with the time left; the game boots.
2. **Many-file data ZIP:** leave the console alone, then browse menus during
   the extraction; there should be no freezes. Send `worker.log`.
3. **PSP/PS1:** LiveArea → Sony's download bar; Adrenaline → in-app progress.
4. **Home:** switch tabs for more than 15 s and come back with no stutter; the
   counts and free space update after an install and after returning from
   LiveArea.

## References

- PSVitaAlive — <https://github.com/VegettoSan/PSVitaAlive> (`docs/PSP_PS1_INSTALL_FLOW.md`)
- PSVitaHub 1.4.0 — <https://github.com/gt5juanpiquer-star/PSVitaHub> (`daemon_tls_http.c`, `vita_zip_install.h`)
- Linux exFAT "speed up file creation in large directories" patch series, 2026 (LKML)
- Douceur & Bolosky, *Progress-based regulation of low-importance processes*, SOSP 1999
- Venkataramani, Kokku & Dahlin, *TCP Nice*, OSDI 2002
- Hahn et al., *FastTrack: Foreground App-Aware I/O Management*, USENIX ATC 2018
- Hwang et al., *ZMS: Zone Abstraction for Mobile Flash Storage*, USENIX ATC 2024

## Optional speed plugins

VitaForge stays in userland and needs no kernel plugin. Users who install
[vita-turbo-wifi](https://github.com/juanjsebgarcia/vita-turbo-wifi) (HT40, no WiFi power-save,
bigger RX buffer) or [vita-turbo-storage](https://github.com/juanjsebgarcia/vita-turbo-storage)
(faster SD2Vita / memory card I/O) get faster downloads and extraction with no change on our side.
