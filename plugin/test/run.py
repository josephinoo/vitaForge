"""Host tests for zipx: builds zips with Python's zipfile, runs zipx_cli on each."""
import os, shutil, subprocess, sys, tempfile, zipfile

CLI = sys.argv[1]
root = tempfile.mkdtemp(prefix="zipx_")
fails = 0

def run(zp, dest, ow=0, *extra, free=None):
    env = dict(os.environ, PLAT_FREE=str(free)) if free is not None else None
    return int(subprocess.run([CLI, zp, dest, str(ow), *extra], capture_output=True, text=True, env=env).stdout.strip())

def check(name, cond):
    global fails
    print(("ok   " if cond else "FAIL ") + name)
    fails += 0 if cond else 1

def mk(name, entries, method=zipfile.ZIP_DEFLATED, z64=False):
    p = os.path.join(root, name + ".zip")
    with zipfile.ZipFile(p, "w", method) as z:
        for n, data in entries:
            zi = zipfile.ZipInfo(n)
            zi.compress_type = method
            with z.open(zi, "w", force_zip64=z64) as f:
                f.write(data)
    return p

big = bytes((i * 7) % 251 for i in range(300000))  # spans several 32 KB chunks
files = [("a.txt", b"hello"), ("dir/sub/b.bin", big), ("dir/empty", b""), ("dir/", b"")]

for label, method, z64 in [("deflate", zipfile.ZIP_DEFLATED, False), ("stored", zipfile.ZIP_STORED, False), ("zip64", zipfile.ZIP_DEFLATED, True)]:
    zp = mk("ok_" + label, files, method, z64)
    d = os.path.join(root, "out_" + label)
    check(f"{label}: rc 0", run(zp, d) == 0)
    check(f"{label}: content", open(d + "/a.txt", "rb").read() == b"hello" and open(d + "/dir/sub/b.bin", "rb").read() == big and os.path.getsize(d + "/dir/empty") == 0)
    check(f"{label}: no .vfpart left", not any(f.endswith(".vfpart") for _, _, fs in os.walk(d) for f in fs))

# ZIP Slip: nothing at all may be written, not even the safe entries
zp = mk("slip", [("safe.txt", b"x"), ("../evil.txt", b"x")])
d = os.path.join(root, "out_slip")
check("zip slip: rejected (-3)", run(zp, d) == -3)
check("zip slip: nothing written", not os.path.exists(d + "/safe.txt") and not os.path.exists(os.path.join(root, "evil.txt")))

# Corrupt data: CRC mismatch -> error, no final file
zp = mk("crc", [("c.bin", big)], zipfile.ZIP_STORED)
raw = bytearray(open(zp, "rb").read()); raw[100] ^= 0xFF; open(zp, "wb").write(raw)
d = os.path.join(root, "out_crc")
check("corrupt: CRC error (-5)", run(zp, d) == -5)
check("corrupt: no final or .vfpart file", not os.path.exists(d + "/c.bin") and not os.path.exists(d + "/c.bin.vfpart"))

# Truncated archive
zp = mk("trunc", files)
open(zp, "wb").write(open(zp, "rb").read()[:-40])
check("truncated: format error (-2)", run(zp, os.path.join(root, "out_trunc")) == -2)

# ZIP64 entry whose local header offset is past any file: used to read outside the window buffer
import struct
for lho in (0x7FFFFFFFFFFFFFF0, 0xFFFFFFFFFFFFFFF0, 1 << 40):
    extra = struct.pack("<HHQ", 1, 8, lho)
    cd = struct.pack("<IHHHHHHIIIHHHHHII", 0x02014b50, 45, 45, 0, 0, 0, 0, 0, 1, 1, 1, len(extra), 0, 0, 0, 0, 0xFFFFFFFF) + b"a" + extra
    zp = os.path.join(root, "lho.zip")
    open(zp, "wb").write(b"\0" * 64 + cd + struct.pack("<IHHHHIIH", 0x06054b50, 0, 0, 1, 1, len(cd), 64, 0))
    check(f"zip64 bad offset {lho:#x}: format error (-2)", run(zp, os.path.join(root, "out_lho")) == -2)

# Not a zip / missing file
open(os.path.join(root, "junk.zip"), "wb").write(b"not a zip" * 20)
check("junk: format error (-2)", run(os.path.join(root, "junk.zip"), os.path.join(root, "out_junk")) == -2)
check("missing: io error (-1)", run(os.path.join(root, "nope.zip"), os.path.join(root, "out_nope")) == -1)

# Data into an already-installed game's folder (VPK installed by the app, data by the plugin)
zp = mk("gamedata", [("assets/a.bin", big), ("assets/b.txt", b"b"), ("savedata/new.sav", b"n")])
d = os.path.join(root, "out_game"); os.makedirs(d + "/sce_sys")
open(d + "/eboot.bin", "wb").write(b"EBOOT"); open(d + "/sce_sys/icon0.png", "wb").write(b"PNG")
check("game dir: rc 0", run(zp, d, 1) == 0)
check("game dir: eboot and icon untouched", open(d + "/eboot.bin", "rb").read() == b"EBOOT" and open(d + "/sce_sys/icon0.png", "rb").read() == b"PNG")
check("game dir: data inside", open(d + "/assets/a.bin", "rb").read() == big and open(d + "/savedata/new.sav", "rb").read() == b"n")

# Overwrite protection and resume after an interrupt
zp = mk("ow", [("keep.txt", b"new"), ("other.txt", b"new")])
d = os.path.join(root, "out_ow"); os.makedirs(d)
open(d + "/keep.txt", "w").write("old")
check("no-overwrite: rc 0", run(zp, d, 0) == 0)
check("no-overwrite: existing kept, missing created", open(d + "/keep.txt").read() == "old" and open(d + "/other.txt").read() == "new")
check("overwrite: replaced", run(zp, d, 1) == 0 and open(d + "/keep.txt").read() == "new")
open(d + "/other.txt", "w").write("ne")  # a crash mid-write left it short
check("resume: half-written file redone", run(zp, d, 0) == 0 and open(d + "/other.txt").read() == "new")

# Unsafe ':' is rejected; a leading "./" stays inside the destination
check("colon: rejected (-3)", run(mk("colon", [("ux0:evil", b"x")]), os.path.join(root, "out_colon")) == -3)
d = os.path.join(root, "out_dot")
check("dot-slash: extracted inside dest", run(mk("dot", [("./a.txt", b"x")]), d) == 0 and os.path.exists(d + "/a.txt"))

# Cancel from the progress callback (-6) leaves nothing half-written
d = os.path.join(root, "out_cancel")
check("cancel: rc -6", run(mk("cancel", [("c.bin", big)]), d, 0, "cancel") == -6)
check("cancel: no final or .vfpart file", os.listdir(d) == [])

# More than 65535 entries (ZIP64 end of central directory)
zp = mk("many", [(f"m/{i}", b"") for i in range(66000)], zipfile.ZIP_STORED)
d = os.path.join(root, "out_many")
check("many entries: all extracted", run(zp, d) == 0 and len(os.listdir(d + "/m")) == 66000)

# Free space: existing files don't count twice
two = [("a.bin", bytes(3_000_000)), ("b.bin", bytes(3_000_000))]
zp = mk("space", two)
d = os.path.join(root, "out_space")
check("space: too small (-4)", run(zp, d, 0, free=5_000_000) == -4)
check("space: fits", run(zp, d, 0, free=8_000_000) == 0)
check("space: nothing new to write", run(zp, d, 0, free=1_100_000) == 0)
check("space: update needs only one file of headroom", run(zp, d, 1, free=4_200_000) == 0)
check("space: update without headroom (-4)", run(zp, d, 1, free=2_000_000) == -4)

# Paths longer than 512 bytes
long = "/".join(["x" * 100] * 7) + "/f"
d = os.path.join(root, "out_long")
check("long path: extracted", run(mk("long", [(long, b"x")]), d) == 0)

# --- pacing and cancel: the progress callback is where the worker sleeps and checks cancel ---
def run2(zp, dest, ow, mode, env=None):
    out = subprocess.run([CLI, zp, dest, str(ow), mode], capture_output=True, text=True,
                         env=dict(os.environ, **(env or {}))).stdout.split()
    return int(out[0]), int(out[1]) if len(out) > 1 else 0

def vfparts(d):
    return [f for _, _, fs in os.walk(d) for f in fs if f.endswith(".vfpart")]

# a highly compressible entry: 64 KB of input inflates to MBs; one callback per input chunk
# held the card for the whole expansion (547 ms slices on hardware)
zeros = bytes(8 * 1024 * 1024)
zp = mk("zeros", [("z.bin", zeros)])
rc, calls = run2(zp, os.path.join(root, "out_zeros"), 0, "count")
check("compressible: rc 0", rc == 0)
check(f"compressible: a callback per output chunk ({calls} > 100)", calls > 100)
check("compressible: content", open(os.path.join(root, "out_zeros/z.bin"), "rb").read() == zeros)

# cancel inside that one big entry: stops early, leaves neither the file nor its .vfpart
d = os.path.join(root, "out_zeros_cancel")
rc, calls = run2(zp, d, 0, "cancel5")
check("cancel mid-entry: rc -6 after 5 calls", rc == -6 and calls == 5)
check("cancel mid-entry: no final file, no .vfpart", not os.path.exists(d + "/z.bin") and not vfparts(d))

# thousands of empty files and dirs: each entry yields once, so pacing and cancel work
many = [(f"m/d{i % 40}/e{i}.txt", b"") for i in range(2000)] + [(f"m/dir{i}/", b"") for i in range(200)]
zp = mk("many", many)
rc, calls = run2(zp, os.path.join(root, "out_many"), 0, "count")
check("many entries: rc 0", rc == 0)
check(f"many entries: a callback per entry ({calls} >= 2200)", calls >= 2200)
check("many entries: all there", all(os.path.exists(os.path.join(root, "out_many", n)) for n, _ in many))
d = os.path.join(root, "out_many_cancel")
rc, calls = run2(zp, d, 0, "cancel3")
written = [f for _, _, fs in os.walk(d) for f in fs]
check("many entries: cancel stops within a few entries", rc == -6 and len(written) <= 3 and not vfparts(d))

# the index pass over a huge directory must yield too (no writes there, done stays 0)
rc, calls = run2(zp, os.path.join(root, "out_many_scan"), 0, "cancel1")
check("index pass: no per-entry stats when the whole zip fits", run2(zp, os.path.join(root, "out_many_cnt"), 0, "count")[1] < 2200 + 2200 // 8)
# tight on space: the exact pass stats every entry and must yield every few (26-130 ms each on hardware)
check("index pass: tight space stats and yields every few entries", run2(zp, os.path.join(root, "out_many_tight"), 0, "count", {"PLAT_FREE": "1"})[1] >= 2200 // 8)
check("index pass: cancellable before anything is written", rc == -6 and not os.path.exists(os.path.join(root, "out_many_scan/m")))

# the made-dir cache must not skip a directory when entries alternate between folders
alt = [("a/x.txt", b"1"), ("b/y.txt", b"2"), ("a/z.txt", b"3"), ("b/c/w.txt", b"4"), ("a/x2.txt", b"5")]
d = os.path.join(root, "out_alt")
check("alternating dirs: rc 0", run(mk("alt", alt), d) == 0)
check("alternating dirs: every file", all(open(os.path.join(d, n), "rb").read() == c for n, c in alt))

# the card fills up mid-entry: error, the old file untouched, no .vfpart left
zp = mk("full", [("keep.bin", big)])
d = os.path.join(root, "out_full"); os.makedirs(d)
open(d + "/keep.bin", "wb").write(b"old data")
rc, _ = run2(zp, d, 1, "count", {"PLAT_WRITE_FAIL_AFTER": "100000", "PLAT_FAST": "1"})
check("card full mid-entry: io error (-1)", rc == -1)
check("card full mid-entry: old file intact, no .vfpart", open(d + "/keep.bin", "rb").read() == b"old data" and not vfparts(d))

# standby mid-extraction kills the zip's and the output's open files: reopened, every file still whole
mixed = [("a/big.bin", big), ("a/mid.bin", big[:150000]), ("b/end.txt", b"end")]
for label, method in [("deflate", zipfile.ZIP_DEFLATED), ("stored", zipfile.ZIP_STORED)]:
    zp = mk("standby_" + label, mixed, method)
    for ow in (0, 1, 2):
        d = os.path.join(root, f"out_standby_{label}_{ow}")
        rc, _ = run2(zp, d, ow, "count", {"PLAT_STANDBY_AFTER": "100000", "PLAT_FAST": "1"})
        check(f"standby ({label}, overwrite {ow}): recovers", rc == 0 and all(open(os.path.join(d, n), "rb").read() == b for n, b in mixed) and not vfparts(d))

# many small files share one inflater and one pair of buffers: each must still come out whole,
# mixed stored/deflated, and an overwrite of existing files must replace them
small = [(f"d{i % 7}/f{i}.bin", bytes((i * 13 + j) % 256 for j in range(i % 900))) for i in range(600)]
for label, method in [("many deflate", zipfile.ZIP_DEFLATED), ("many stored", zipfile.ZIP_STORED)]:
    zp = mk(label.replace(" ", "_"), small, method)
    d = os.path.join(root, "out_" + label.replace(" ", "_"))
    ok = run(zp, d) == 0 and all(open(os.path.join(d, n), "rb").read() == b for n, b in small)
    check(f"{label}: 600 small files intact", ok and not vfparts(d))
    for n, _ in small[:50]: open(os.path.join(d, n), "wb").write(b"stale")
    ok = run(zp, d, 1) == 0 and all(open(os.path.join(d, n), "rb").read() == b for n, b in small)
    check(f"{label}: overwrite replaces existing files", ok and not vfparts(d))

# direct mode (data jobs, VPK stage): final names only, never a .vfpart, existing files replaced
zp = mk("direct", small)
d = os.path.join(root, "out_direct")
check("direct: 600 small files intact", run(zp, d, 2) == 0 and all(open(os.path.join(d, n), "rb").read() == b for n, b in small) and not vfparts(d))
for n, _ in small[:50]: open(os.path.join(d, n), "wb").write(b"stale")
check("direct: overwrite replaces existing files", run(zp, d, 2) == 0 and all(open(os.path.join(d, n), "rb").read() == b for n, b in small))
zp = mk("direct_crc", [("c.bin", big)], zipfile.ZIP_STORED)
raw = bytearray(open(zp, "rb").read()); raw[100] ^= 0xFF; open(zp, "wb").write(raw)
d = os.path.join(root, "out_direct_crc")
check("direct: CRC failure leaves no broken file", run(zp, d, 2) == -5 and not os.path.exists(d + "/c.bin"))

# a CRC failure on an update keeps the old file too
zp = mk("crc_ow", [("c.bin", big)], zipfile.ZIP_STORED)
raw = bytearray(open(zp, "rb").read()); raw[100] ^= 0xFF; open(zp, "wb").write(raw)
d = os.path.join(root, "out_crc_ow"); os.makedirs(d)
open(d + "/c.bin", "wb").write(b"old data")
check("CRC failure on update: -5, old file intact", run(zp, d, 1) == -5 and open(d + "/c.bin", "rb").read() == b"old data" and not vfparts(d))

# cancel on an update keeps the old file
zp = mk("cancel_ow", [("c.bin", big)])
d = os.path.join(root, "out_cancel_ow"); os.makedirs(d)
open(d + "/c.bin", "wb").write(b"old data")
check("cancel on update: old file intact", run(zp, d, 1, "cancel") == -6 and open(d + "/c.bin", "rb").read() == b"old data" and not vfparts(d))

# a file under more folders than the Vita allows is left out
deep = "/".join("abcdefghij") + "/deep.txt"
zp = mk("deep", [(deep, b"x"), ("ok.txt", b"ok")])
d = os.path.join(root, "out_deep")
env = dict(os.environ, PLAT_DEEP="deep.txt")
check("too deep: skipped, the rest extracted", subprocess.run([CLI, zp, d, "2"], capture_output=True, text=True, env=env).stdout.strip() == "0" and open(d + "/ok.txt").read() == "ok" and not os.path.exists(os.path.join(d, deep)))

# tight SceShell memory: drops optional 2x64 KB read windows and steps chunk size down (report 480)
zp = mk("lowmem", [("a/big.bin", big), ("b/small.txt", b"hello")])
d = os.path.join(root, "out_lowmem")
env = dict(os.environ, PLAT_MEM_LIMIT="98304")
check("low memory: extracts within 96 KB", subprocess.run([CLI, zp, d, "2"], capture_output=True, text=True, env=env).stdout.strip() == "0" and open(d + "/a/big.bin", "rb").read() == big and open(d + "/b/small.txt").read() == "hello")

shutil.rmtree(root)
print("zipx: all passed" if not fails else f"zipx: {fails} FAILED")
sys.exit(1 if fails else 0)
