/* dl.h over BearSSL 0.6 + SceNet (tls_http.h), usable directly from SceShell.
 * Zero SceHttp / SceSsl / SceLibc dependency — supports modern TLS 1.2 + ECDSA + ChaCha20/AES-GCM. */
#include "dl.h"
#include "plat.h"
#include "tls_http.h"
#include <psp2/kernel/threadmgr.h>
#include <psp2/kernel/processmgr.h>
#include <psp2/kernel/clib.h>
#include <psp2/net/net.h>
#include <psp2/sysmodule.h>
#include <string.h>

#define NET_MEM (128 * 1024)
/* ux0 writes are faster in big requests (stock SD2Vita: 128 KiB+ beats small blocks), so fill this before writing */
#define RBUF_SZ (128 * 1024)
static unsigned char *net_mem;
static int net_ready;

static int net_up(void)
{
	if (net_ready) return 0;
	if (!net_mem) {
		net_mem = (unsigned char *)plat_alloc(NET_MEM);
		if (!net_mem) return -1;
	}
	if (sceSysmoduleIsLoaded(SCE_SYSMODULE_NET) != SCE_SYSMODULE_LOADED)
		plat_log("load_net", sceSysmoduleLoadModule(SCE_SYSMODULE_NET));
	SceNetInitParam p = { net_mem, NET_MEM, 0 };
	plat_log("netinit", sceNetInit(&p));
	net_ready = 1;
	return 0;
}

static void u64s(char *out, uint64_t v)
{
	char t[24];
	int i = 24;
	t[--i] = 0;
	do { t[--i] = (char)('0' + v % 10); v /= 10; } while (v);
	strcpy(out, t + i);
}

int dl_init(void) { return net_up(); }

int dl_stream(const char *url, int ranged, uint64_t start, uint64_t end, unsigned char *buf, uint32_t cap,
              int (*sink)(const void *data, int n, void *user), void *user)
{
	if (net_up()) return DL_E_NET;
	char range_hdr[64];
	const char *rh = NULL;
	if (ranged) {
		strcpy(range_hdr, "bytes=");
		u64s(range_hdr + 6, start);
		strcpy(range_hdr + strlen(range_hdr), "-");
		u64s(range_hdr + strlen(range_hdr), end);
		rh = range_hdr;
	}
	int err = 0, code = 0;
	uint64_t clen = 0, tlen = 0;
	DaemonHttpStream *s = daemon_http_open(url, "GET", rh, &err, &code, &clen, &tlen);
	if (!s) {
		plat_log("stream open err", err);
		return DL_E_NET;
	}
	plat_log("stream status", code);
	int rc = DL_E_NET;
	/* a 200 to a mid-file range would splice the wrong bytes into the download */
	if (code != 206 && !(code == 200 && (!ranged || start == 0))) {
		rc = DL_E_HTTP;
		goto done;
	}
	uint64_t left = end - (ranged ? start : 0) + 1;
	/* where a slow background download spends its time: upstream (network+TLS) or handing to SceDownload */
	uint64_t t_read = 0, t_send = 0, t;
	while (left) {
		t = sceKernelGetProcessTimeWide();
		int n = daemon_http_read(s, buf, cap);
		t_read += sceKernelGetProcessTimeWide() - t;
		if (n <= 0) goto done;
		if ((uint64_t)n > left) n = (int)left;
		t = sceKernelGetProcessTimeWide();
		if (sink(buf, n, user)) { t_send += sceKernelGetProcessTimeWide() - t; rc = DL_E_CANCEL; goto done; }
		t_send += sceKernelGetProcessTimeWide() - t;
		left -= (uint64_t)n;
	}
	rc = DL_OK;
done:
	plat_log("stream ms reading upstream", (int)(t_read / 1000));
	plat_log("stream ms sending to SceDownload", (int)(t_send / 1000));
	daemon_http_close(s);
	return rc;
}

/* Stall watchdog. After the console sleeps (screen off) the socket is dead but recv never
 * returned: the job sat at 41/427 MB with no retry (Gangstar Miami, 2026-12-08). A thread
 * aborts the download's socket when no byte came for STALL_US; recv then fails, dl_get returns
 * DL_E_NET and the retry loop resumes with Range from what is on disk.
 * shortcut: watches only dl_get's single stream, not the archive.org 4x workers. */
#define STALL_US (45ULL * 1000 * 1000)
static SceUID wd_lock = -1;
static int wd_sock = -1;            /* under wd_lock: the live download socket, -1 when none */
static int wd_running;              /* under wd_lock: the watchdog thread exists */
static volatile uint64_t wd_rx_us;  /* last time a byte arrived (or the stream opened) */

/* lives only while a download runs: idle, the plugin has no thread waking up */
static int wd_thread(SceSize a, void *p)
{
	(void)a; (void)p;
	for (;;) {
		sceKernelDelayThread(5 * 1000 * 1000);
		sceKernelLockMutex(wd_lock, 1, NULL);
		if (wd_sock < 0) { wd_running = 0; sceKernelUnlockMutex(wd_lock, 1); break; }
		uint64_t now = sceKernelGetProcessTimeWide();
		if (now - wd_rx_us > STALL_US) {
			plat_log("stall: aborting download socket", (int)((now - wd_rx_us) / 1000000));
			sceNetSocketAbort(wd_sock, 0);
			wd_rx_us = now; /* once per stall */
		}
		sceKernelUnlockMutex(wd_lock, 1);
	}
	return sceKernelExitDeleteThread(0);
}

static void wd_watch(int sock)
{
	if (wd_lock < 0) wd_lock = sceKernelCreateMutex("vitaforge_wd", 0, 0, NULL);
	if (wd_lock < 0) return;
	sceKernelLockMutex(wd_lock, 1, NULL);
	wd_rx_us = sceKernelGetProcessTimeWide();
	wd_sock = sock;
	if (sock >= 0 && !wd_running) {
		SceUID t = sceKernelCreateThread("vitaforge_wd", wd_thread, 0x80, 0x1000, 0, 0, NULL);
		if (t >= 0 && sceKernelStartThread(t, 0, NULL) >= 0) wd_running = 1;
	}
	sceKernelUnlockMutex(wd_lock, 1);
}

int dl_get(const char *url, const char *part, dl_progress cb, void *user, int *status)
{
	if (net_up()) return DL_E_NET;
	int64_t have = plat_file_size(part);
	if (have < 0) have = 0;

	char range_hdr[48];
	const char *rh = NULL;
	if (have > 0) {
		strcpy(range_hdr, "bytes=");
		u64s(range_hdr + 6, (uint64_t)have);
		strcpy(range_hdr + strlen(range_hdr), "-");
		rh = range_hdr;
	}

	int err = 0, code = 0, out = -1, rc = DL_E_NET;
	uint64_t clen = 0, tlen = 0;
	DaemonHttpStream *s = daemon_http_open(url, "GET", rh, &err, &code, &clen, &tlen);
	if (!s) {
		plat_log("dl_get open err", err);
		return DL_E_NET;
	}
	plat_log("status", code);
	wd_watch(daemon_http_sock(s));
	if (status) *status = code;
	if (code == 416) { rc = DL_OK; goto done; }
	if (code >= 500 || code == 408 || code == 429) goto done;
	if (code != 200 && code != 206) { rc = DL_E_HTTP; goto done; }
	if (code == 200 && have > 0) { plat_remove(part); have = 0; }

	uint64_t total = tlen ? tlen : (clen ? (uint64_t)have + clen : 0);
	unsigned char *rbuf = (unsigned char *)plat_alloc(RBUF_SZ);
	if (!rbuf) { rc = DL_E_NET; goto done; }
	out = plat_open(part, PLAT_A);
	if (out < 0) { rc = DL_E_IO; plat_free(rbuf); goto done; }
	for (;;) {
		/* TLS hands back one record (<=16 KiB) per read: gather a full buffer per disk write */
		int fill = 0, n = 0;
		while (fill < RBUF_SZ && (n = daemon_http_read(s, rbuf + fill, RBUF_SZ - fill)) > 0) { fill += n; wd_rx_us = sceKernelGetProcessTimeWide(); }
		if (fill && plat_write(out, rbuf, (uint32_t)fill) != fill) { rc = DL_E_IO; break; }
		if (fill && dl_on_data) dl_on_data(rbuf, (uint32_t)fill, (uint64_t)have);
		have += fill;
		if (n < 0) break; /* bytes already read are on disk, so the retry resumes after them */
		/* a clean close short of the known size is a cut connection: retryable, never a finished file */
		if (n == 0 && fill < RBUF_SZ) { rc = (total && (uint64_t)have < total) ? DL_E_NET : DL_OK; break; }
		if (cb && cb((uint64_t)have, total, user)) { rc = DL_E_CANCEL; break; }
	}
	plat_free(rbuf);
done:
	if (out >= 0) plat_close(out);
	wd_watch(-1); /* before close: the watchdog must never abort a reused socket number */
	daemon_http_close(s);
	return rc;
}

/* ==== archive.org 4x parallel Range accelerator, ported from PSVitaHub's daemon
 * (src/daemon/daemon_main.c: ia_worker_thread_entry / archive_parallel_stream), with the
 * author's permission. archive.org throttles each TCP socket, so 4 sockets fetch 4 x 128 KB
 * blocks at once and the blocks are forwarded in strict order. */
#define IA_ACCEL_ENABLED 0
#define IA_WORKERS 4
#define IA_CHUNK_SIZE (128 * 1024)
static int ia_busy; /* one accelerated stream at a time (512 KB of buffers) */

typedef struct {
	const char *url;
	uint64_t start, len;
	unsigned char *buf;
	uint32_t got;
	int ok, status;
	volatile int *abort;
} ia_job;

static int ia_worker(SceSize args, void *argp)
{
	(void)args;
	ia_job *j = *(ia_job **)argp;
	char rh[64];
	strcpy(rh, "bytes=");
	u64s(rh + 6, j->start);
	strcpy(rh + strlen(rh), "-");
	u64s(rh + strlen(rh), j->start + j->len - 1);
	static const uint32_t backoff_ms[3] = { 300, 800, 1500 };
	for (int attempt = 0; attempt < 3 && !*j->abort; ++attempt) {
		int err = 0, status = 0;
		uint64_t cl = 0, tot = 0;
		DaemonHttpStream *st = daemon_http_open(j->url, "GET", rh, &err, &status, &cl, &tot);
		j->status = status;
		if (st && status == 206) {
			uint32_t got = 0;
			while (got < j->len && !*j->abort) {
				int r = daemon_http_read(st, j->buf + got, (size_t)(j->len - got));
				if (r <= 0) break;
				got += (uint32_t)r;
			}
			daemon_http_close(st);
			if (got == j->len) { j->got = got; j->ok = 1; return sceKernelExitThread(0); }
		} else if (st) {
			daemon_http_close(st);
		}
		if (attempt < 2 && !*j->abort) sceKernelDelayThread(backoff_ms[attempt] * 1000u);
	}
	j->ok = 0;
	return sceKernelExitThread(0);
}

int dl_stream_ia(const char *url, uint64_t start, uint64_t end,
                 int (*sink)(const void *data, int n, void *user), void *user, uint64_t *sent)
{
	*sent = 0;
	/* shortcut: disabled after on-device failure (2026-12-04): rounds of 4 fresh TLS connections
	 * starve SceDownload between rounds (0x80103a1a at 86 of 509 MB) and a hung worker blocked the
	 * proxy slot forever. Re-enable only with streaming workers and a bounded wait. */
	if (IA_ACCEL_ENABLED == 0) return DL_E_NET;
	if (!sceClibStrstr(url, "archive.org") || end - start + 1 < 512ULL * 1024ULL) return DL_E_NET;
	if (__atomic_exchange_n(&ia_busy, 1, __ATOMIC_SEQ_CST)) { plat_log("ia4x busy", 0); return DL_E_NET; }
	if (net_up()) { __atomic_store_n(&ia_busy, 0, __ATOMIC_SEQ_CST); return DL_E_NET; }

	/* resolve the 302 to the dn*.archive.org node once, so the workers don't each redirect */
	static char final_url[2048];
	final_url[0] = 0;
	int err = 0, status = 0;
	uint64_t cl = 0, tot = 0;
	DaemonHttpStream *probe = daemon_http_open_ex(url, "GET", "bytes=0-0", &err, &status, &cl, &tot,
	                                              final_url, sizeof(final_url));
	if (probe) daemon_http_close(probe);
	if (status != 206 || !final_url[0]) {
		plat_log("ia4x probe failed", status ? status : err);
		__atomic_store_n(&ia_busy, 0, __ATOMIC_SEQ_CST);
		return DL_E_NET;
	}
	unsigned char *mem = (unsigned char *)plat_alloc(IA_WORKERS * IA_CHUNK_SIZE);
	if (!mem) { plat_log("ia4x no memory", 0); __atomic_store_n(&ia_busy, 0, __ATOMIC_SEQ_CST); return DL_E_NET; }
	plat_log("ia4x start", (int)((end - start + 1) / 1024));
	/* like PSVitaHub: answer SceDownload's headers now, not after the first 128 KB round */
	if (sink(mem, 0, user)) { plat_free(mem); __atomic_store_n(&ia_busy, 0, __ATOMIC_SEQ_CST); return DL_E_CANCEL; }

	int rc = DL_OK;
	uint64_t pos = start;
	while (pos <= end && rc == DL_OK) {
		ia_job jobs[IA_WORKERS];
		ia_job *ptrs[IA_WORKERS];
		SceUID tids[IA_WORKERS];
		volatile int abort_round = 0;
		int active = 0;
		uint64_t launch = pos;
		for (int i = 0; i < IA_WORKERS && launch <= end; ++i) {
			uint64_t rem = end - launch + 1;
			memset(&jobs[i], 0, sizeof(jobs[i]));
			jobs[i].url = final_url;
			jobs[i].start = launch;
			jobs[i].len = rem > IA_CHUNK_SIZE ? IA_CHUNK_SIZE : rem;
			jobs[i].buf = mem + (size_t)i * IA_CHUNK_SIZE;
			jobs[i].abort = &abort_round;
			ptrs[i] = &jobs[i];
			/* PSVitaHub runs these at 0x80; 0x8000 stack because tls_http keeps ~17 KB of URL/header buffers on it */
			SceUID th = sceKernelCreateThread("vitaforge_ia", ia_worker, 0x80, 0x8000, 0, 0, NULL);
			if (th < 0) break;
			if (sceKernelStartThread(th, sizeof(ptrs[i]), &ptrs[i]) < 0) { sceKernelDeleteThread(th); break; }
			tids[active++] = th;
			launch += jobs[i].len;
		}
		if (!active) { rc = DL_E_NET; break; }
		/* wait for and forward the blocks in strict order so SceDownload sees one continuous body */
		for (int i = 0; i < active; ++i) {
			sceKernelWaitThreadEnd(tids[i], NULL, NULL);
			sceKernelDeleteThread(tids[i]);
			if (rc != DL_OK) continue;
			if (!jobs[i].ok) {
				plat_log("ia4x block failed, falling back to 1 conn", jobs[i].status);
				abort_round = 1;
				rc = DL_E_NET;
			} else if (sink(jobs[i].buf, (int)jobs[i].got, user)) {
				abort_round = 1;
				rc = DL_E_CANCEL;
			} else {
				pos += jobs[i].got;
				*sent += jobs[i].got;
			}
		}
	}
	plat_free(mem);
	__atomic_store_n(&ia_busy, 0, __ATOMIC_SEQ_CST);
	plat_log("ia4x done rc", rc);
	return rc;
}
