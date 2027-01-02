/* Queue orchestration: job/state/ctl files, retries, md5, extraction.
 * Portable; the network (dl.h) and OS (plat.h) are behind interfaces. */
#include "worker.h"
#include "dl.h"
#include "jobs.h"
#include "md5.h"
#include "plat.h"
#include "notify_vita.h"
#include "vpk_vita.h"
#include "zipx.h"
#include "pace.h"
#include <string.h>

#define MAX_TRIES 5

typedef struct {
	char id[64], job_path[600], state_path[600], ctl_path[600];
	job_t job;
	state_t st;
	uint64_t last_save, last_ctl;
	int ctl; /* last control seen: 0 none, 1 pause, 2 cancel */
} ctx_t;

static ctx_t C;
static char found[64][64]; /* ids discovered in one scan (queue is small) */
static int nfound;
/* ponytail: past MAX_DONE + 64 finished jobs left in the queue new ones can starve again; the app should purge them */
#define MAX_DONE 256
/* Jobs already completed/failed/cancelled: never touched again, so skip their file reads every tick. */
static char done_ids[MAX_DONE][64];
static int ndone, done_next;

static int is_done(const char *id)
{
	for (int i = 0; i < ndone; i++) if (!strcmp(done_ids[i], id)) return 1;
	return 0;
}

static void mark_done(const char *id)
{
	if (is_done(id)) return;
	strncpy(done_ids[done_next], id, 63); /* ring: a forgotten id just costs one re-read */
	done_ids[done_next][63] = 0;
	done_next = (done_next + 1) % MAX_DONE;
	if (ndone < MAX_DONE) ndone++;
}

static void scan_cb(const char *name, void *u)
{
	(void)u;
	size_t n = strlen(name);
	if (n > 4 && n < 64 && !strcmp(name + n - 4, ".job") && nfound < 64) {
		memcpy(found[nfound], name, n - 4);
		found[nfound][n - 4] = 0;
		if (!is_done(found[nfound])) nfound++; /* finished jobs must not fill the list and hide waiting ones */
	}
}

static int cat(char *dst, size_t cap, const char *a, const char *b, const char *c)
{
	size_t la = strlen(a), lb = strlen(b), lc = strlen(c);
	if (la + lb + lc + 1 > cap) return -1;
	memcpy(dst, a, la); memcpy(dst + la, b, lb); memcpy(dst + la + lb, c, lc + 1);
	return 0;
}

static void save(int force)
{
	uint64_t now = plat_now();
	/* progress at most every 5 s: each save is ~5 card ops SceShell queues behind (took 3.7 s/10 s
	 * in report #617 under heavy extract I/O); status changes still force immediately. */
	if (!force && now >= C.last_save && now - C.last_save < 5) return; /* a clock set back still saves */
	C.last_save = now;
	C.st.updated = now;
	if (plat_file_size(C.job_path) < 0) return; /* removed from VitaForge meanwhile: don't recreate its state */
	state_write(C.state_path, &C.st);
}

static void set(int status, const char *err)
{
	C.st.status = status;
	if (err) { strncpy(C.st.error, err, sizeof(C.st.error) - 1); C.st.error[sizeof(C.st.error) - 1] = 0; }
	else C.st.error[0] = 0;
	save(1);
}

/* Reads <id>.ctl. "resume" is consumed here. */
static void poll_ctl(void)
{
	char buf[16] = { 0 };
	int fd = plat_open(C.ctl_path, PLAT_R);
	C.ctl = 0;
	if (fd < 0) return;
	int n = plat_read(fd, buf, sizeof(buf) - 1);
	plat_close(fd);
	if (n <= 0) return;
	if (!strncmp(buf, "cancel", 6)) C.ctl = 2;
	else if (!strncmp(buf, "pause", 5)) C.ctl = 1;
	else if (!strncmp(buf, "resume", 6)) plat_remove(C.ctl_path);
}

static int cancel_requested(void)
{
	/* the progress notification's cancel button: pause (reversible from VitaForge), and write
	 * the ctl so the job stays paused instead of the next poll clearing it */
	if (notify_cancel_take()) {
		int fd = plat_open(C.ctl_path, PLAT_W);
		if (fd >= 0) { plat_write(fd, "pause", 5); plat_close(fd); }
		plat_log("notification cancel: paused", 0);
		C.ctl = 1;
		return 1;
	}
	uint64_t now = plat_now();
	if (now != C.last_ctl) { C.last_ctl = now; poll_ctl(); }
	return C.ctl != 0;
}

static const char *Q; /* queue dir of the running tick (defined below) */
/* Notification words in the app's language: the app writes <queue>/strings.txt, English if absent. */
static struct { char dl[48], pause_q[64], inst[48], done[48], ready[64], paused[48], cancelled[48], failed[48]; } S;
static void load_strings(void)
{
	static char buf[1024];
	char p[600];
	strcpy(S.dl, "Downloading"); strcpy(S.inst, "Installing"); strcpy(S.done, "Installed");
	strcpy(S.ready, "Open VitaForge to install"); strcpy(S.pause_q, "Pause download?"); strcpy(S.paused, "Paused");
	strcpy(S.cancelled, "Cancelled"); strcpy(S.failed, "Failed");
	if (!Q || cat(p, sizeof(p), Q, "strings.txt", "")) return;
	int fd = plat_open(p, PLAT_R);
	if (fd < 0) return;
	int n = plat_read(fd, buf, sizeof(buf) - 1);
	plat_close(fd);
	if (n <= 0) return;
	buf[n] = 0;
	kv_get(buf, "downloading", S.dl, sizeof(S.dl));
	kv_get(buf, "installing", S.inst, sizeof(S.inst));
	kv_get(buf, "installed", S.done, sizeof(S.done));
	kv_get(buf, "ready", S.ready, sizeof(S.ready));
	kv_get(buf, "paused", S.paused, sizeof(S.paused));
	kv_get(buf, "cancelled", S.cancelled, sizeof(S.cancelled));
	kv_get(buf, "failed", S.failed, sizeof(S.failed));
	kv_get(buf, "pause_q", S.pause_q, sizeof(S.pause_q));
}

static const char *job_icon(void);
/* "open VitaForge to install" only for PSP/PS1 PKGs (queue/psp_<key>.pkg): VitaForge converts
 * those on open. A ROM is already in its final place, so it is just done. */
static int needs_app(void)
{
	const char *b = strrchr(C.job.dest, '/');
	size_t n = strlen(C.job.dest);
	return !strcmp(C.job.kind, "vpk_only") && b && !strncmp(b + 1, "psp_", 4) && n > 4 && !strcmp(C.job.dest + n - 4, ".pkg");
}

/* result toast, unless the progress notification is up: its last line already says it */
static void toast(const char *msg) { if (!notify_progress_live()) notify_send(C.job.name, msg, job_icon()); }

/* "1.2 GB" / "345 MB" into out */
static void fmt_size(char *out, size_t cap, uint64_t b)
{
	uint64_t mb = b >> 20;
	if (mb >= 1024) {
		uint64_t t = (b * 10) >> 30; /* tenths of a GB */
		plat_snprintf(out, cap, "%u.%u GB", (unsigned)(t / 10), (unsigned)(t % 10));
	} else plat_snprintf(out, cap, "%u MB", (unsigned)mb);
}

static uint64_t last_note;
/* time left: smoothed bytes/s of this phase; reset when the phase changes or progress goes back */
static struct { const char *phase; uint64_t start_us, last_us, last_have, rate; } E;
static uint64_t eta_secs(const char *phase, uint64_t have, uint64_t total)
{
	uint64_t now = plat_us();
	if (phase != E.phase || have < E.last_have) {
		E.phase = phase; E.rate = 0; E.start_us = E.last_us = now; E.last_have = have;
		return 0;
	}
	uint64_t dt = now - E.last_us;
	if (dt >= 500000u) {
		uint64_t inst = (have - E.last_have) * 1000000u / dt;
		E.rate = E.rate ? (E.rate * 3 + inst) / 4 : inst;
		E.last_us = now; E.last_have = have;
	}
	/* the first seconds are TLS setup / the index pass: no guess yet */
	if (!E.rate || !total || have >= total || now - E.start_us < 3000000u) return 0;
	return (total - have + E.rate - 1) / E.rate;
}
/* SceShell progress notification, at most once a second: real bytes, not a stand-in */
static void note(const char *phase, uint64_t have, uint64_t total, int force)
{
	uint64_t now = plat_now();
	if (!force && now == last_note) return;
	last_note = now;
	plat_keep_awake(); /* screen-off sleep killed the socket mid-download (2026-12-08) */
	char sub[128], a[24], b[24];
	unsigned pct = total ? (unsigned)(have * 100 / total) : 0;
	if (total) {
		fmt_size(a, sizeof(a), have);
		fmt_size(b, sizeof(b), total);
		char eta[24];
		jobs_fmt_eta(eta, sizeof(eta), eta_secs(phase, have, total));
		plat_snprintf(sub, sizeof(sub), "%s %s / %s (%u%%)%s", phase, a, b, pct, eta);
	} else plat_snprintf(sub, sizeof(sub), "%s", phase);
	notify_progress(C.job.name, sub, (float)pct, C.job.title_id, S.pause_q);
}
static int dl_cb(uint64_t have, uint64_t total, void *u)
{
	(void)u;
	C.st.downloaded = have;
	if (total) C.st.total = total;
	note(S.dl, have, total ? total : C.job.size, 0);
	save(0);
	return cancel_requested();
}

/* Temporary perf log (2026-12-07, "the plugin freezes the Vita"): every 10 s, where the
 * extraction spent its time. ms values in worker.log are hex. */
static uint64_t ex_meta_seen; /* zipx_meta_us at the last callback */
static uint32_t ex_files_seen; /* zipx_files at the last callback */
static pace_t ex_pace;
static struct { uint64_t win, last, work, notes, saves, sleeps, slowest, bytes0, cancel_at; unsigned calls, idle_calls; } X;
/* worst single op per window: a blocking SceIo call no yield can split, and the probe's view */
static void ex_max_log(void)
{
	plat_log("perf ex max open/close ms", (int64_t)(zipx_meta_max_us / 1000));
	plat_log("perf ex max read/write ms", (int64_t)(zipx_io_max_us / 1000));
	plat_log("perf ex max inflate ms", (int64_t)(zipx_inflate_max_us / 1000));
	plat_log("perf ex probe late max ms", (int64_t)(plat_probe_late_max_us / 1000));
	plat_log("perf ex probe stat max ms", (int64_t)(plat_probe_stat_max_us / 1000));
	zipx_meta_max_us = zipx_io_max_us = zipx_inflate_max_us = 0;
	plat_probe_late_max_us = plat_probe_stat_max_us = 0;
}
static void ex_perf(uint64_t done)
{
	uint64_t now = plat_us();
	if (!X.win) { X.win = X.last = now; X.bytes0 = done; return; }
	if (now - X.win < 10000000u) return;
	plat_log_hold(1);
	plat_log("perf ex window ms", (int64_t)((now - X.win) / 1000));
	plat_log("perf ex inflate+io ms", (int64_t)(X.work / 1000));
	plat_log("perf ex notify ms", (int64_t)(X.notes / 1000));
	plat_log("perf ex state-save ms", (int64_t)(X.saves / 1000));
	plat_log("perf ex sleep ms", (int64_t)(X.sleeps / 1000));
	plat_log("perf ex slowest slice ms", (int64_t)(X.slowest / 1000));
	plat_log("perf ex slices", X.calls);
	plat_log("perf ex idle slices", X.idle_calls);
	plat_log("perf ex pace k x256", ex_pace.k_q8);
	plat_log("perf ex pace base us", ex_pace.base_us);
	plat_log("perf ex KB written", (int64_t)((done - X.bytes0) >> 10));
	plat_log("perf ex files", zipx_files);
	plat_log("perf ex open+close+rename ms", (int64_t)(zipx_meta_us / 1000));
	zipx_files = 0;
	plat_log("perf ex inflate+crc ms", (int64_t)(zipx_inflate_us / 1000));
	plat_log("perf ex read+write ms", (int64_t)(zipx_io_us / 1000));
	zipx_meta_us = zipx_inflate_us = zipx_io_us = 0;
	ex_max_log();
	plat_log_hold(0);
	uint64_t keep = X.last;
	memset(&X, 0, sizeof(X));
	X.win = now; X.last = keep; X.bytes0 = done;
}

static int ex_cb(uint64_t done, uint64_t total, void *u)
{
	(void)u;
	uint64_t t0 = plat_us();
	if (X.last) { uint64_t w = t0 - X.last; X.work += w; if (w > X.slowest) X.slowest = w; }
	X.calls++;
	C.st.extract_done = done;
	C.st.extract_total = total;
	note(S.inst, done, total, 0);
	uint64_t t1 = plat_us();
	X.notes += t1 - t0;
	save(0);
	uint64_t t2 = plat_us();
	X.saves += t2 - t1;
	/* inflate + card writes inside SceShell made the whole Vita sluggish (2026-12-05) with 1 ms:
	 * ~4 ms per 64 KB leaves the shell and the game room; costs ~2.5 min per 2.4 GB */
	/* a VPK lands while the user is in the shell or a game: give the shell twice the room */
	/* the fixed 4 ms left the card and CPU busy 86% of the time (perf log 2026-12-07: 8.6 s of
	 * 10 s inflating, ~35 ms slices) and SceShell crawled: rest as long as the slice worked */
	{
		uint32_t worked = X.last ? (uint32_t)((t0 - X.last) / 1000u) : 0;
		uint32_t floor_ms = strcmp(C.job.kind, "data") ? 8 : 4;
		/* adaptive (MS Manners / TCP Nice): creating files in a folder of thousands walks it on the
		 * card, and SceShell's reads queue behind those kernel-side ops (no thread priority reaches
		 * them). Our own open/close latency rising above its baseline means the shell is on the card:
		 * back off; nobody touching the pad: rest less. See pace.c. */
		uint64_t meta_us = zipx_meta_us >= ex_meta_seen ? zipx_meta_us - ex_meta_seen : zipx_meta_us;
		uint32_t files = zipx_files >= ex_files_seen ? zipx_files - ex_files_seen : zipx_files;
		int idle = plat_user_idle_ms() >= 5000u;
		X.idle_calls += (unsigned)idle;
		uint32_t rest = pace_rest_ms(&ex_pace, worked, files, meta_us, idle, floor_ms);
		plat_sleep_ms(rest);
	}
	X.last = plat_us();
	X.sleeps += X.last - t2;
	ex_perf(done);
	ex_meta_seen = zipx_meta_us; /* after ex_perf, which may have zeroed them */
	ex_files_seen = zipx_files;
	int stop = cancel_requested();
	if (stop && !X.cancel_at) X.cancel_at = plat_us();
	return stop;
}

static const char *zerr(int rc)
{
	switch (rc) {
	case ZIPX_E_IO: return "extract: disk error";
	case ZIPX_E_FORMAT: return "extract: not a valid zip";
	case ZIPX_E_PATH: return "extract: unsafe path in zip";
	case ZIPX_E_SPACE: return "extract: not enough free space";
	case ZIPX_E_CRC: return "extract: corrupt data (CRC)";
	default: return "extract failed";
	}
}

/* Streaming md5: hashed while downloading so a finished file is never read back in full
 * (minutes of disk + CPU on GB game data). Valid only if every byte from 0 went through it;
 * a resume after a restart or pause falls back to verify_md5's full read. */
void (*dl_on_data)(const void *data, uint32_t n, uint64_t offset);
static md5_t live_md5;
static uint64_t live_hashed;
static int live_ok;

static void live_md5_data(const void *data, uint32_t n, uint64_t offset)
{
	if (offset == 0) { md5_init(&live_md5); live_hashed = 0; live_ok = 1; } /* fresh file or a 200 restart */
	if (!live_ok || offset != live_hashed) { live_ok = 0; return; }
	md5_update(&live_md5, data, n);
	live_hashed += n;
}

static int verify_md5(const char *path)
{
	if (live_ok && (int64_t)live_hashed == plat_file_size(path)) {
		char hex[33];
		md5_hex(&live_md5, hex);
		live_ok = 0;
		for (int i = 0; i < 32; i++)
			if ((hex[i] | 0x20) != (C.job.md5[i] | 0x20)) return 1;
		return 0;
	}
	live_ok = 0;
	/* 128 KB reads (as the download's RBUF_SZ): 16 KB made a resumed 2 GB file 131k card
	 * requests; the 4 ms rest per block keeps the same share of idle time */
	enum { MD5_BUF = 128 * 1024 };
	unsigned char *buf = (unsigned char *)plat_alloc(MD5_BUF);
	if (!buf) return -1;
	char hex[33];
	md5_t m;
	int fd = plat_open(path, PLAT_R);
	if (fd < 0) { plat_free(buf); return -1; }
	md5_init(&m);
	int n;
	while ((n = plat_read(fd, buf, MD5_BUF)) > 0) {
		md5_update(&m, buf, (size_t)n);
		plat_sleep_ms(4);
		if (cancel_requested()) { plat_close(fd); plat_free(buf); return 2; }
	}
	plat_close(fd);
	plat_free(buf);
	if (n < 0) return -1;
	md5_hex(&m, hex);
	for (int i = 0; i < 32; i++) /* case-insensitive compare */
		if ((hex[i] | 0x20) != (C.job.md5[i] | 0x20)) return 1;
	return 0;
}

/* ux0:data/vitaforge/datadirs/<key>.txt: the top-level folders a game's data zip made,
 * so VitaForge can delete them on uninstall. Key = "<key>_data.zip" (bg_jobs.rs); ROM zips skipped. */
static int dirs_fd;
static void dirs_cb(const char *name, void *u)
{
	(void)u;
	char line[600];
	if (cat(line, sizeof(line), C.job.extract_to, "/", name)) return;
	plat_write(dirs_fd, line, (uint32_t)strlen(line));
	plat_write(dirs_fd, "\n", 1);
}
static void record_data_dirs(void)
{
	const char *base = strrchr(C.job.dest, '/');
	base = base ? base + 1 : C.job.dest;
	size_t n = strlen(base), suf = strlen("_data.zip");
	if (n <= suf || strcmp(base + n - suf, "_data.zip") || n - suf > 100) return;
	char key[104], path[600];
	memcpy(key, base, n - suf);
	key[n - suf] = 0;
	plat_mkdir_p("ux0:data/vitaforge/datadirs");
	if (cat(path, sizeof(path), "ux0:data/vitaforge/datadirs/", key, ".txt")) return;
	dirs_fd = plat_open(path, PLAT_W);
	if (dirs_fd < 0) return;
	zipx_top_names(C.job.dest, dirs_cb, NULL);
	plat_close(dirs_fd);
}

/* Returns when the job reached a terminal state, was paused, or was cancelled. */
static const char *Q; /* queue dir of the running tick */

/* <queue>/<id>.png, staged by the app per job so each card shows its own game */
static const char *job_icon(void)
{
	static char p[600];
	return cat(p, sizeof(p), "ux0:bgdl/vitaforge_", C.id, ".png") ? NULL : p;
}

/* The one place extraction runs: below SceShell's UI priority, and that priority comes back
 * on every outcome because nothing returns between the two plat_thread_prio calls. */
static int extract_job(int vpk, char tid[16])
{
	memset(&X, 0, sizeof(X)); /* else the gap since the last job reads as one slice */
	zipx_meta_max_us = zipx_io_max_us = zipx_inflate_max_us = 0;
	ex_meta_seen = zipx_meta_us;
	ex_files_seen = zipx_files;
	pace_init(&ex_pace);
	int prev = plat_thread_prio(PLAT_PRIO_EXTRACT);
	int prev_io = plat_io_prio_low();
	plat_probe_start();
	uint64_t t0 = plat_us();
	int rc = vpk ? vpk_install(C.job.dest, ex_cb, NULL, tid)
	             : zipx_extract(C.job.dest, C.job.extract_to,
	                            /* data re-extracts everything on retry (overwrite=1): no .vfpart */
	                            C.job.overwrite ? ZIPX_DIRECT : 0, ex_cb, NULL);
	plat_probe_stop();
	plat_io_prio_restore(prev_io);
	plat_thread_prio(prev);
	plat_log_hold(1);
	ex_max_log();
	if (X.cancel_at) plat_log("perf ex cancel->return ms", (int64_t)((plat_us() - X.cancel_at) / 1000));
	plat_log("perf ex total s", (int64_t)((plat_us() - t0) / 1000000u));
	plat_log("perf ex rc", rc);
	plat_log_hold(0);
	return rc;
}

static void run_job(void)
{
	char part[600], tid[16] = { 0 };
	if (cat(part, sizeof(part), C.job.dest, ".part", "")) { set(JS_FAILED, "dest path too long"); return; }

	/* the file may already be fully downloaded (crash between rename and state save) */
	live_ok = 0;
	dl_on_data = C.job.md5[0] ? live_md5_data : NULL;
	int have_file = plat_file_size(C.job.dest) >= 0 && (C.job.size == 0 || (uint64_t)plat_file_size(C.job.dest) == C.job.size);
	if (!have_file) {
		/* make sure the target folder (e.g. a ROM directory) exists before opening .part */
		const char *slash = strrchr(part, '/');
		if (slash && slash > part && slash[-1] != ':') {
			char dir[600];
			size_t dlen = (size_t)(slash - part);
			if (dlen < sizeof(dir)) { memcpy(dir, part, dlen); dir[dlen] = 0; plat_mkdir_p(dir); }
		}
		int tries = 0, rc = DL_E_NET, http = 0;
		set(JS_DOWNLOADING, NULL);
		while (tries < MAX_TRIES) {
			if (cancel_requested()) goto interrupted;
			uint64_t before = C.st.downloaded;
			plat_log("dl_get start try", tries);
			rc = dl_get(C.job.url, part, dl_cb, NULL, &http);
			plat_log("dl_get rc", rc);
			if (rc == DL_OK || rc == DL_E_HTTP || rc == DL_E_CANCEL) break;
			/* a card error is retried too: standby invalidates the open .part. Unless the card is full. */
			int64_t free_b = plat_free_space(C.job.dest);
			if (rc == DL_E_IO && free_b >= 0 && free_b < 1048576) break;
			/* Forward progress resets the retry budget so sleep/Wi-Fi blips on big files never give up early. */
			if (C.st.downloaded > before) tries = 0;
			else tries++;
			for (int s = 0; s < (2 << tries) && s < 60; s++) { /* 4,8,16,32,60 s, interruptible */
				plat_sleep_ms(1000);
				if (cancel_requested()) goto interrupted;
			}
		}
		if (rc == DL_E_CANCEL) goto interrupted;
		/* like 201/207 below, say so on the console too: these used to fail silently */
		if (rc == DL_E_HTTP) {
			char msg[64] = "Server refused the download (HTTP ";
			char *e = msg + strlen(msg);
			int code = http > 0 && http < 1000 ? http : 0;
			e[0] = (char)('0' + code / 100); e[1] = (char)('0' + code / 10 % 10); e[2] = (char)('0' + code % 10);
			e[3] = ')'; e[4] = 0;
			set(JS_FAILED, msg);
			toast(S.failed);
			return;
		}
		if (rc == DL_E_IO) { set(JS_FAILED, "couldn't write the download (disk full?)"); toast(S.failed); return; }
		if (rc != DL_OK) { set(JS_FAILED, "network error: gave up after 5 retries"); toast(S.failed); return; }
		if (plat_rename(part, C.job.dest)) { set(JS_FAILED, "couldn't finalise the download"); return; }
	}
	if (C.job.md5[0]) {
		set(JS_VERIFYING, NULL);
		int v = verify_md5(C.job.dest);
		for (int t = 0; v < 0 && t < 3; t++) { /* a read error (standby) must not throw the download away */
			plat_sleep_ms(2000);
			v = verify_md5(C.job.dest);
		}
		if (v == 2) goto interrupted;
		if (v) { plat_remove(C.job.dest); set(JS_FAILED, v < 0 ? "couldn't read the download" : "md5 mismatch: download is corrupt"); return; }
	}
	if (!strcmp(C.job.kind, "data")) {
		set(JS_EXTRACTING, NULL);
		int rc = extract_job(0, tid);
		if (rc == ZIPX_E_CANCEL) goto interrupted;
		if (rc) { set(JS_FAILED, zerr(rc)); toast(S.failed); return; }
		record_data_dirs();
		plat_remove(C.job.dest);
	} else if (!strcmp(C.job.kind, "vpk")) {
		set(JS_EXTRACTING, NULL);
		int rc = extract_job(1, tid);
		if (rc == ZIPX_E_CANCEL) goto interrupted;
		if (rc) { set(JS_FAILED, "vpk install failed"); toast(S.failed); return; }
		plat_remove(C.job.dest);
	}
	set(JS_COMPLETED, NULL);
	notify_completed(Q, C.id, tid);
	toast(needs_app() ? S.ready : S.done);
	return;

interrupted:
	if (C.ctl == 2) { plat_remove(part); set(JS_CANCELLED, NULL); plat_remove(C.ctl_path); }
	else set(JS_PAUSED, NULL); /* stays paused until a "resume" ctl arrives */
}

static char end_title[128], end_how[160], end_key[128];
static int end_pending;

/* jobs of one game (VPK + data) share a notification; title id, or the name for ROMs */
static const char *game_key(void) { return C.job.title_id[0] ? C.job.title_id : C.job.name; }

/* every exit of a job ends its progress notification with how it went */
static void run(void)
{
	last_note = 0;
	memset(&E, 0, sizeof(E)); /* a new job: no speed carried over from the last one */
	load_strings();
	/* another game: close the last one's notification so the new one gets its own icon */
	if (end_pending && strcmp(end_key, game_key())) { end_pending = 0; notify_progress_end(end_title, end_how); }
	run_job();
	const char *how = C.st.status == JS_COMPLETED ? (needs_app() ? S.ready : S.done)
	                : C.st.status == JS_PAUSED ? S.paused
	                : C.st.status == JS_CANCELLED ? S.cancelled
	                : S.failed;
	/* closed only once the queue is idle: a VPK and its data share one notification */
	strncpy(end_title, C.job.name, sizeof(end_title) - 1);
	strncpy(end_how, how, sizeof(end_how) - 1);
	strncpy(end_key, game_key(), sizeof(end_key) - 1);
	end_key[sizeof(end_key) - 1] = 0;
	end_pending = 1;
}

static int load(const char *q, const char *id)
{
	memset(&C, 0, sizeof(C));
	strncpy(C.id, id, sizeof(C.id) - 1);
	return (cat(C.job_path, sizeof(C.job_path), q, C.id, ".job") ||
	        cat(C.state_path, sizeof(C.state_path), q, C.id, ".state") ||
	        cat(C.ctl_path, sizeof(C.ctl_path), q, C.id, ".ctl")) ? -1 : 0;
}

int worker_tick(const char *qdir)
{
	Q = qdir;
	int before;
rescan:
	before = ndone;
	nfound = 0;
	if (plat_list(qdir, scan_cb, NULL)) return 0;
	/* oldest first: ids are increasing hex stamps, so shorter is older, then strcmp. The listing
	 * order of ux0 is not creation order, and a game's data must run after its VPK. */
	for (int i = 1; i < nfound; i++)
		for (int j = i; j > 0; j--) {
			size_t a = strlen(found[j - 1]), b = strlen(found[j]);
			if (a < b || (a == b && strcmp(found[j - 1], found[j]) <= 0)) break;
			char t[64];
			memcpy(t, found[j], sizeof(t)); memcpy(found[j], found[j - 1], sizeof(t)); memcpy(found[j - 1], t, sizeof(t));
		}
	for (int i = 0; i < nfound; i++) {
		if (is_done(found[i]) || load(qdir, found[i])) continue;
		if (job_read(C.job_path, &C.job)) {
			if (state_read(C.state_path, &C.st)) { /* never reported: tell VitaForge */
				memset(&C.st, 0, sizeof(C.st));
				set(JS_FAILED, "invalid job file");
			}
			continue;
		}
		if (state_read(C.state_path, &C.st)) {
			memset(&C.st, 0, sizeof(C.st));
			C.st.status = JS_QUEUED;
			C.st.total = C.job.size;
			save(1);
		}
		if (C.st.status == JS_COMPLETED || C.st.status == JS_FAILED || C.st.status == JS_CANCELLED) { mark_done(C.id); continue; }
		poll_ctl();
		if (C.ctl == 2) {
			char part[600];
			if (!cat(part, sizeof(part), C.job.dest, ".part", "")) plat_remove(part);
			set(JS_CANCELLED, NULL);
			plat_remove(C.ctl_path);
			return 1;
		}
		if (C.ctl == 1) { /* pause before/while idle: nothing runs */
			if (C.st.status != JS_PAUSED) set(JS_PAUSED, NULL);
			continue;
		}
		if (C.job.bgdl && plat_file_size(C.job.dest) < 0) { /* the shell is still downloading it */
			if (C.st.status != JS_DOWNLOADING) set(JS_DOWNLOADING, NULL);
			continue;
		}
		run();
		return 1;
	}
	/* a full list of finished jobs may hide a waiting one: look again now, not after the 5 min sleep.
	 * Only while done_ids grows, so it always ends. */
	if (nfound == 64 && ndone > before) goto rescan;
	if (end_pending) { end_pending = 0; notify_progress_end(end_title, end_how); }
	return 0;
}

void worker_heartbeat(const char *qdir)
{
	char p[600], t[24];
	uint64_t v = plat_now();
	int i = 24;
	t[--i] = 0;
	do { t[--i] = (char)('0' + v % 10); v /= 10; } while (v);
	if (cat(p, sizeof(p), qdir, "heartbeat", "")) return;
	int fd = plat_open(p, PLAT_W);
	if (fd < 0) return;
	plat_write(fd, t + i, (uint32_t)strlen(t + i));
	plat_close(fd);
}
