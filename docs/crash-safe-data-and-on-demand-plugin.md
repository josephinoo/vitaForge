# Crash-safe data install and on-demand plugin loading

This document covers two changes to background downloads (`vitaforge_bg.suprx`):

1. **Crash-safe data publishing.** A power cut, a forced shutdown or an error mid-install no longer leaves a game's data half-written.
2. **On-demand plugin loading.** The plugin is no longer listed in `ur0:tai/config.txt` and never asks for a reboot. VitaForge injects it into SceShell when it is needed.

---

## 1. The problem

### 1.1 Half-written data

The plugin worker used to extract the data ZIP **straight into** the final folder (`ux0:data/<game>`), one file at a time:

```mermaid
flowchart LR
    Z[Downloaded ZIP] -->|file 1| D[(ux0:data/Game)]
    Z -->|file 2| D
    Z -->|...| D
    Z -->|file N| D
    X{{Power cut at file k}} -.-> D
```

If the console lost power at file *k*:

- files 1 to *k-1* were new, mixed with old ones;
- file *k* was truncated;
- the folder *looked* valid, so the game started with inconsistent data. The failures showed up later: crashes, corrupt textures or broken saves.

There were two more gaps:

- data could be overwritten **while the game was reading it**;
- nothing forced writes to the card (`sceIoSync`), so the `completed` state could reach the card before the data did.

### 1.2 Plugin install

The plugin was listed under `*main` in `ur0:tai/config.txt` and needed a **reboot**. This caused several problems:

- A plugin bug ran **on every boot**. It already happened once: the console hung at startup and had to be recovered by holding L.
- Every plugin update forced a reboot.
- Uninstalling meant editing `config.txt`.

---

## 2. Background

The design applies classic crash-consistency techniques, adapted to what the Vita's file system allows.

| Technique | Source | How we use it |
|---|---|---|
| **Shadow paging** | R. A. Lorie, *Physical Integrity in a Large Segmented Database*, ACM TODS 2(1), 1977 | All writes go to a private copy (`.vfstage_<id>`); the live data is untouched until the commit. |
| **Write-ahead logging with redo/undo** | C. Mohan et al., *ARIES: A Transaction Recovery Method…*, ACM TODS 17(1), 1992 | The `committing` state is the intent record (redo). The `.vfundo_<id>` folder is the undo log. |
| **Idempotent recovery** | J. Gray & A. Reuter, *Transaction Processing: Concepts and Techniques*, 1992 | Re-running the publish after a crash gives the same result; there is no need to know where it stopped. |
| **Persistence ordering and rename** | T. S. Pillai et al., *All File Systems Are Not Created Equal: On the Complexity of Crafting Crash-Consistent Applications*, OSDI 2014 | A rename is only safe if the data is on disk **before** the rename and the result is persisted **after** it. That is why `sceIoSync` runs before and after the commit. |
| **Single commit point** | Two-phase commit, Gray 1978 (*Notes on Data Base Operating Systems*) | Exactly one moment (writing `committing`) separates "throw everything away" from "finish everything". |

### 2.1 Vita constraints that shape the design

- `ux0:` has no journaling, and its rename **won't replace** an existing file. `plat_rename` handles this with a `remove` and a retry.
- Every create or rename in a large folder walks the whole folder (measured: about 850 ms per file in a folder of 3215 files). So the stage folder sits **next to** the destination, on the same device, and a new folder moves in with **one rename** instead of one per file.
- The plugin thread has a 32 KB stack, so recursive walks keep their buffers on the heap.

---

## 3. Design: publishing in four phases

```mermaid
stateDiagram-v2
    [*] --> downloading
    downloading --> verifying: .part → zip + sync
    verifying --> extracting: md5 ok
    extracting --> extracting: crash → .vfstage dropped, re-extracted
    extracting --> waiting_for_game: extraction done
    waiting_for_game --> committing: game closed + sync (COMMIT POINT)
    committing --> committing: crash → merge re-run (redo)
    committing --> completed: merge ok + sync + drop .vfundo
    committing --> failed: merge fails → restore .vfundo (undo)
    completed --> [*]
```

### Phase 1: extract into the shadow copy

```
<extract_to>/.vfstage_<id>/   ← the ZIP is extracted here
<extract_to>/<game>/          ← untouched
```

Any crash or error in this phase is handled by deleting `.vfstage_<id>`. The real destination was never touched.

### Phase 2: wait for the game to close

If the job has a `title_id`, the worker calls `sceAppMgrGetIdByName(title_id)` once a second. While it returns a process, the notification shows *"Close the game to finish"*. When it returns `0x80802012` (no such process), the worker moves on. Pausing or cancelling while waiting drops the stage folder and leaves the destination untouched.

### Phase 3: commit

```mermaid
sequenceDiagram
    participant W as Worker
    participant FS as ux0:
    W->>FS: sceIoSync (.vfstage data on disk)
    W->>FS: state = committing (atomic tmp+rename write)
    W->>FS: sceIoSync (the commit on disk)
    Note over W,FS: From here on, a crash means FINISH, not discard
    loop for each entry in .vfstage
        alt missing in the destination
            W->>FS: rename(stage/x, dest/x)   (whole folder: 1 operation)
        else folder in both
            W->>W: merge recursively
        else file in both
            W->>FS: rename(dest/x, .vfundo/x)   (undo)
            W->>FS: rename(stage/x, dest/x)
        end
    end
    W->>FS: sceIoSync
    W->>FS: delete .vfundo, delete zip
    W->>FS: state = completed
```

### Phase 4: recovery

On startup, a job in the `committing` state is **neither downloaded nor extracted again**: the merge is re-run. This is safe because the merge is idempotent:

- whatever was already moved is no longer in `.vfstage`, so it is not moved again;
- if the original is already in `.vfundo`, it is not overwritten, because that copy is the true previous version and never one of our own files.

While a job is `committing`, pause and cancel are ignored: finishing is the only safe way out.

### 3.1 What happens to the user's files

An update **merges** instead of replacing the folder. Saves or configs that a port keeps in `ux0:data/<game>` and that the new ZIP doesn't contain **are kept**.

```mermaid
flowchart TB
    subgraph Before["ux0:data/Game (before)"]
        a1[a.bin v1]
        s1[user's save.dat]
    end
    subgraph Stage[".vfstage_id"]
        a2[a.bin v2]
        n2[new.bin]
    end
    subgraph After["ux0:data/Game (after)"]
        a3[a.bin v2]
        s3[user's save.dat ✓]
        n3[new.bin]
    end
    subgraph Undo[".vfundo_id (deleted at the end)"]
        u1[a.bin v1]
    end
    Before --> After
    Stage --> After
    a1 -.-> u1
```

### 3.2 Improvement over the usual approach

The usual approach in other Vita background services is to **refuse** to install when the destination folder already exists, and leave updates to the app. Our design supports updates with guarantees:

| Situation | Usual approach | VitaForge |
|---|---|---|
| Fresh install | stage folder + rename | stage folder + **one** rename |
| Update | refused | merge with **undo**: user files kept |
| Crash during commit | n/a | idempotent **redo** |
| Error during commit | n/a | **rollback** from `.vfundo` |
| Game running | waits for the app that asked for the download | waits for the **game** that uses the data |

### 3.3 VPKs

VPKs were already extracted into their own stage folder and promoted with PromoterUtil. One step was added: before promoting, if the app is **not** running but AppMgr still holds its record, the record is released with `sceAppMgrQuitApp`. Without this, updating an app that just exited can fail. If the app is running, for example VitaForge updating itself, it is left alone.

---

## 4. On-demand plugin loading

```mermaid
sequenceDiagram
    participant VF as VitaForge
    participant FS as ux0:data/vitaforge/bg
    participant SH as SceShell
    participant PL as vitaforge_bg.suprx

    VF->>FS: fresh heartbeat + proxy answers?
    alt already running
        FS-->>VF: yes → done
    else not running
        VF->>SH: sceAppMgrGetIdByName("NPXS19999") → pid
        VF->>FS: claim-<pid>-<boot> exists (±2 s)?
        alt exists
            VF-->>VF: already tried this boot → don't inject again
        else missing
            VF->>FS: create claim + sceIoSync
            VF->>SH: taiLoadStartModuleForPid(pid, ux0:app/VITAFORGE/plugins/vitaforge_bg.suprx)
            SH->>PL: module_start
            PL->>PL: another copy loaded? → START_FAILED
            PL->>FS: heartbeat + hook
            VF->>FS: wait up to 5 s for the heartbeat
            VF->>VF: migrate: drop the *main line in config.txt and the ur0:tai binary
        end
    end
```

### 4.1 Pieces

| Piece | Where | Why |
|---|---|---|
| Physical path | `ux0:app/VITAFORGE/plugins/vitaforge_bg.suprx` | SceShell can't see another app's `app0:`. The plugin ships inside the VPK, so updating VitaForge updates the plugin. |
| Per-boot claim | `claim-<SceShell pid>-<boot>` | Boot time is computed as clock minus uptime. Guarantees **one attempt per boot**: a load that crashes is never retried in a loop. |
| Double-load guard | `plugin.c: already_loaded()` | Walks `sceKernelGetModuleList`. If another `vitaforge_bg` is already there (for example, the old one from `config.txt`), the new one doesn't start. |
| Not unloadable | `module_stop` → `SCE_KERNEL_STOP_CANCEL` | The thread, the notification callback, the hook and the sockets point into the plugin's code: unloading it live would crash SceShell. |
| Single load point | `bg_jobs::enqueue_with` | Every job, native-bar or plugin, makes sure the plugin is running. If it can't start, the job waits in the queue. |
| Silent start | `App` (Home offer) | With the mode on, VitaForge loads the plugin in the background when it opens, so pending jobs resume after a reboot. |
| Migration | `bg_plugin::migrate_legacy` | Only **after** on-demand loading worked are the `*main` line and the `ur0:tai` binary removed. If the new load fails, the old setup stays intact. |

### 4.2 Why it is safer

```mermaid
flowchart LR
    subgraph Before
        B1[Power on] --> B2[taiHEN reads config.txt] --> B3[Plugin loads on every boot]
        B3 --> B4{{bug = console won't boot}}
    end
    subgraph Now
        A1[Power on] --> A2[Clean system]
        A3[Open VitaForge] --> A4[Plugin loads once]
        A4 --> A5{{bug = that attempt is lost; a reboot clears it}}
    end
```

Rebooting always returns the console to a clean state. The worst case goes from "the console won't boot" to "background downloads don't work this boot".

---

## 5. Files

| File | Change |
|---|---|
| `plugin/stage.c`, `plugin/stage.h` | New portable module: `stage_merge` (idempotent merge with undo) and `stage_rmtree` |
| `plugin/worker.c` | `publish_data`: stage folder → wait for the game → commit → merge → sync; `committing` recovery; pause and cancel ignored during the commit |
| `plugin/jobs.h`, `plugin/jobs.c` | New `committing` state |
| `plugin/plat.h`, `plat_vita.c`, `plat_posix.c` | `plat_is_dir`, `plat_rmdir`, `plat_sync` (`sceIoSync`), `plat_app_running` (`sceAppMgrGetIdByName`) |
| `plugin/vpk_vita.c` | `release_app` before promoting |
| `plugin/plugin.c` | Double-load guard; `module_stop` refuses to unload |
| `src/install/bg_plugin.rs` | `ensure_loaded`, `load_into_shell`, `migrate_legacy`; `PluginStatus` reduced to `Active` / `NotInstalled` |
| `src/install/bg_jobs.rs` | `committing` → `Extracting` in the UI; load in `enqueue_with`; `wait_close` string |
| `src/app/…`, `i18n/*.ftl` | No more "install and reboot" flow; new string in 5 languages |

---

## 6. Tests

### On the computer (`make -C plugin test`, `cargo +nightly test --target aarch64-apple-darwin`)

| Test | What it checks |
|---|---|
| `stage_tests` (unit.c) | New folder with 1 rename; update that keeps saves; undo that restores; redo after a crash without overwriting the original; file ↔ folder |
| `publish: updated, user file kept` | End-to-end merge, no `.vfstage` or `.vfundo` left behind |
| `commit redo` | A `committing` job finishes **without downloading** and ignores cancel |
| `stale stage` | A half extraction is dropped and the destination is untouched |
| `game open` | Waits for the game to close, then publishes |
| `game open + pause` | Pausing while waiting leaves the live data untouched |

### On the Vita

1. Console without the `config.txt` line → queue data → the plugin loads without a reboot.
2. Open and close VitaForge twice → only one copy (`plugin_log.txt` shows `ALREADY_LOADED` if another load was attempted).
3. Download data with the game open → "Close the game…" appears; once it closes, the data is published.
4. Power off mid-extraction → `ux0:data/<game>` untouched; extraction starts over on return.
5. Power off during `committing` → the merge finishes on return.
6. Update a port that keeps saves in its folder → saves kept.
7. Console with the old install → after the first on-demand load, the `*main` line is gone.

---

## 7. Known limits

- **Per-file atomicity, not per-tree.** `ux0:` has no atomic rename for merging trees. The guarantee is "redo until complete" or "undo back to the previous version", never a permanent in-between state. For the milliseconds the merge takes, a concurrent reader could see a mix, which is why the worker waits for the game to close.
- **Partial rollback.** If the merge fails, `.vfundo` restores the replaced files, but **new** files that were already moved stay. They break nothing, because the old game doesn't use them.
- **One load attempt per boot.** If loading fails, a reboot is needed to retry. This is intentional: it prevents injection loops that crash SceShell.
- **No live plugin update.** A new VitaForge brings a new plugin, but the one already loaded keeps running until the next reboot.
- **Not yet verified on hardware:** `taiLoadStartModuleForPid` into SceShell from an app, and the real cost of `sceIoSync` on large cards.

## 8. References

1. R. A. Lorie. *Physical Integrity in a Large Segmented Database.* ACM Transactions on Database Systems 2(1), 1977.
2. C. Mohan, D. Haderle, B. Lindsay, H. Pirahesh, P. Schwarz. *ARIES: A Transaction Recovery Method Supporting Fine-Granularity Locking and Partial Rollbacks Using Write-Ahead Logging.* ACM TODS 17(1), 1992.
3. J. Gray. *Notes on Data Base Operating Systems.* Operating Systems: An Advanced Course, Springer LNCS 60, 1978.
4. J. Gray, A. Reuter. *Transaction Processing: Concepts and Techniques.* Morgan Kaufmann, 1992.
5. T. S. Pillai, V. Chidambaram, R. Alagappan, S. Al-Kiswany, A. C. Arpaci-Dusseau, R. H. Arpaci-Dusseau. *All File Systems Are Not Created Equal: On the Complexity of Crafting Crash-Consistent Applications.* USENIX OSDI 2014.
6. V. Chidambaram, T. S. Pillai, A. C. Arpaci-Dusseau, R. H. Arpaci-Dusseau. *Optimistic Crash Consistency.* ACM SOSP 2013.
7. taiHEN: `taiLoadStartModuleForPidForUser`, `taiHookFunctionImport`. `taihen.h` header in the VitaSDK.
