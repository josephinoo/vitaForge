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
/* Jobs already completed/failed/cancelled: never touched again, so skip their file reads every tick. */
static char done_ids[64][64];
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
	done_next = (done_next + 1) % 64;
	if (ndone < 64) ndone++;
}

static void scan_cb(const char *name, void *u)
{
	(void)u;
	size_t n = strlen(name);
	if (n > 4 && n < 64 && !strcmp(name + n - 4, ".job") && nfound < 64) {
		memcpy(found[nfound], name, n - 4);
		found[nfound++][n - 4] = 0;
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
	if (!force && now == C.last_save) return; /* at most once a second */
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
	uint64_t now = plat_now();
	if (now != C.last_ctl) { C.last_ctl = now; poll_ctl(); }
	return C.ctl != 0;
}

static int dl_cb(uint64_t have, uint64_t total, void *u)
{
	(void)u;
	C.st.downloaded = have;
	if (total) C.st.total = total;
	save(0);
	return cancel_requested();
}

static int ex_cb(uint64_t done, uint64_t total, void *u)
{
	(void)u;
	C.st.extract_done = done;
	C.st.extract_total = total;
	save(0);
	plat_sleep_ms(1); /* inflate is pure CPU inside SceShell: give the shell a slice */
	return cancel_requested();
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

static int verify_md5(const char *path)
{
	enum { MD5_BUF = 16384 };
	unsigned char *buf = (unsigned char *)plat_alloc(MD5_BUF);
	if (!buf) return -1;
	char hex[33];
	md5_t m;
	int fd = plat_open(path, PLAT_R);
	if (fd < 0) { plat_free(buf); return -1; }
	md5_init(&m);
	for (int n; (n = plat_read(fd, buf, MD5_BUF)) > 0;) {
		md5_update(&m, buf, (size_t)n);
		plat_sleep_ms(1);
		if (cancel_requested()) { plat_close(fd); plat_free(buf); return 2; }
	}
	plat_close(fd);
	plat_free(buf);
	md5_hex(&m, hex);
	for (int i = 0; i < 32; i++) /* case-insensitive compare */
		if ((hex[i] | 0x20) != (C.job.md5[i] | 0x20)) return 1;
	return 0;
}

/* Returns when the job reached a terminal state, was paused, or was cancelled. */
static const char *Q; /* queue dir of the running tick */

/* A data job "<key>_data.zip" belongs to the VPK job "<key>.vpk" of the same app.
 * Its data is extracted only after that VPK installed, so a failed update never
 * leaves new data beside the old app. 0 = go, 1 = wait, -1 = the VPK failed. */
static int sibling_vpk(void)
{
	static job_t sj;
	static state_t ss;
	char want[512], p[600];
	size_t n = strlen(C.job.dest), suf = strlen("_data.zip");
	if (strcmp(C.job.kind, "data") || n <= suf || strcmp(C.job.dest + n - suf, "_data.zip")) return 0;
	if (n - suf + 5 > sizeof(want)) return 0;
	memcpy(want, C.job.dest, n - suf);
	memcpy(want + n - suf, ".vpk", 5);
	for (int i = 0; i < nfound; i++) {
		if (!strcmp(found[i], C.id) || cat(p, sizeof(p), Q, found[i], ".job")) continue;
		if (job_read(p, &sj) || strcmp(sj.kind, "vpk") || strcmp(sj.dest, want)) continue;
		if (cat(p, sizeof(p), Q, found[i], ".state") || state_read(p, &ss)) return 1;
		if (ss.status == JS_COMPLETED) return 0;
		if (ss.status == JS_FAILED || ss.status == JS_CANCELLED) return -1;
		return 1;
	}
	return 0; /* no paired VPK (download-only, or already forgotten) */
}

static void run(void)
{
	char part[600], tid[16] = { 0 };
	if (cat(part, sizeof(part), C.job.dest, ".part", "")) { set(JS_FAILED, "dest path too long"); return; }

	/* the file may already be fully downloaded (crash between rename and state save) */
	int have_file = plat_file_size(C.job.dest) >= 0 && (C.job.size == 0 || (uint64_t)plat_file_size(C.job.dest) == C.job.size);
	if (!have_file) {
		int tries = 0, rc = DL_E_NET, http = 0;
		set(JS_DOWNLOADING, NULL);
		while (tries < MAX_TRIES) {
			if (cancel_requested()) goto interrupted;
			uint64_t before = C.st.downloaded;
			plat_log("dl_get start try", tries);
			rc = dl_get(C.job.url, part, dl_cb, NULL, &http);
			plat_log("dl_get rc", rc);
			if (rc == DL_OK || rc == DL_E_HTTP || rc == DL_E_CANCEL || rc == DL_E_IO) break;
			/* Forward progress resets the retry budget so sleep/Wi-Fi blips on big files never give up early. */
			if (C.st.downloaded > before) tries = 0;
			else tries++;
			for (int s = 0; s < (2 << tries) && s < 60; s++) { /* 4,8,16,32,60 s, interruptible */
				plat_sleep_ms(1000);
				if (cancel_requested()) goto interrupted;
			}
		}
		if (rc == DL_E_CANCEL) goto interrupted;
		if (rc == DL_E_HTTP) { set(JS_FAILED, "server refused the download (HTTP error)"); return; }
		if (rc == DL_E_IO) { set(JS_FAILED, "couldn't write the download (disk full?)"); return; }
		if (rc != DL_OK) { set(JS_FAILED, "network error: gave up after 5 retries"); return; }
		if (plat_rename(part, C.job.dest)) { set(JS_FAILED, "couldn't finalise the download"); return; }
	}
	if (C.job.md5[0]) {
		set(JS_VERIFYING, NULL);
		int v = verify_md5(C.job.dest);
		if (v == 2) goto interrupted;
		if (v) { plat_remove(C.job.dest); set(JS_FAILED, v < 0 ? "couldn't read the download" : "md5 mismatch: download is corrupt"); return; }
	}
	if (!strcmp(C.job.kind, "data")) {
		int sib = sibling_vpk();
		if (sib > 0) { set(JS_QUEUED, NULL); return; } /* worker_tick re-checks it */
		if (sib < 0) { plat_remove(C.job.dest); set(JS_FAILED, "app install failed: data not extracted"); return; }
		set(JS_EXTRACTING, NULL);
		int rc = zipx_extract(C.job.dest, C.job.extract_to, C.job.overwrite, ex_cb, NULL);
		if (rc == ZIPX_E_CANCEL) goto interrupted;
		if (rc) { set(JS_FAILED, zerr(rc)); notify_send(C.job.name, zerr(rc)); return; }
		plat_remove(C.job.dest);
	} else if (!strcmp(C.job.kind, "vpk")) {
		set(JS_EXTRACTING, NULL);
		int rc = vpk_install(C.job.dest, ex_cb, NULL, tid);
		if (rc == ZIPX_E_CANCEL) goto interrupted;
		if (rc) { set(JS_FAILED, "vpk install failed"); notify_send(C.job.name, "Install failed"); return; }
		plat_remove(C.job.dest);
	}
	set(JS_COMPLETED, NULL);
	notify_completed(Q, C.id, tid);
	notify_send(C.job.name, !strcmp(C.job.kind, "vpk_only") ? "Ready to install" : "Installed");
	return;

interrupted:
	if (C.ctl == 2) { plat_remove(part); set(JS_CANCELLED, NULL); plat_remove(C.ctl_path); }
	else set(JS_PAUSED, NULL); /* stays paused until a "resume" ctl arrives */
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
	nfound = 0;
	if (plat_list(qdir, scan_cb, NULL)) return 0;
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
		if (plat_file_size(C.job.dest) >= 0 && sibling_vpk() > 0) { /* downloaded, waiting for its app */
			if (C.st.status != JS_QUEUED) set(JS_QUEUED, NULL);
			continue;
		}
		run();
		return 1;
	}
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
