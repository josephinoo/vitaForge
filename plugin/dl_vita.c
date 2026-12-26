/* dl.h over BearSSL 0.6 + SceNet (tls_http.h), usable directly from SceShell.
 * Zero SceHttp / SceSsl / SceLibc dependency — supports modern TLS 1.2 + ECDSA + ChaCha20/AES-GCM. */
#include "dl.h"
#include "dl_sched.h"
#include "plat.h"
#include "tls_http.h"
#include <psp2/kernel/threadmgr.h>
#include <psp2/kernel/cpu.h>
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
		uint64_t last_rx = __atomic_load_n(&wd_rx_us, __ATOMIC_RELAXED);
		if (now - last_rx > STALL_US) {
			plat_log("stall: aborting download socket", (int)((now - last_rx) / 1000000));
			sceNetSocketAbort(wd_sock, 0);
			__atomic_store_n(&wd_rx_us, now, __ATOMIC_RELAXED); /* once per stall */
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
	__atomic_store_n(&wd_rx_us, sceKernelGetProcessTimeWide(), __ATOMIC_RELAXED);
	wd_sock = sock;
	if (sock >= 0 && !wd_running) {
		SceUID t = sceKernelCreateThread("vitaforge_wd", wd_thread, 0x80, 0x1000, 0, 0, NULL);
		if (t >= 0 && sceKernelStartThread(t, 0, NULL) >= 0) wd_running = 1;
	}
	sceKernelUnlockMutex(wd_lock, 1);
}

/* ==== Adaptive parallel keep-alive Range downloader ====
 * 1..3 persistent-TLS workers (Falcon, IEEE TPDS '23), each with 2 pipelined Range requests
 * (Rodriguez & Biersack, IEEE/ACM ToN '02) -> 4x128 KiB ordered sliding window ->
 * 1 sequential writer to .part (Swargo et al., SC '25) with work-conserving straggler hedging
 * (LÆDGE, USENIX NSDI '21). Preserves zero extra disk space, ux0-safe writes, and live MD5. */
#define PAR_MIN_TOTAL (4ULL * 1024 * 1024)
#define DL_E_FALLBACK (-99)

typedef struct {
	const char *final_url;
	unsigned char *bufs;
	dl_sched_t sched;
	SceUID lock;
	SceUID work_evf;
	SceUID write_evf;
	int socks[DL_MAX_WORKERS];
	volatile int abort;
	int logged_fail;
	int pipe_fails;         /* under lock: pipelined responses lost in a row; PIPE_MAX_FAILS turns it off */
} par_ctx_t;

typedef struct {
	par_ctx_t *ctx;
	int id;
} par_arg_t;

static void task_range(char *rh, const dl_task_t *t)
{
	strcpy(rh, "bytes=");
	u64s(rh + 6, t->off);
	strcpy(rh + strlen(rh), "-");
	u64s(rh + strlen(rh), t->off + (uint64_t)t->len - 1);
}

/* Pipeline depth 2 (Rodriguez & Biersack, IEEE/ACM ToN '02): while chunk `cur` streams in, the
 * request for `nxt` is already on the wire, so the socket never idles a round trip between
 * chunks (measured: 67% of a 128 KiB keep-alive request to archive.org was waiting). */
#define PIPE_MAX_FAILS 3

static int par_worker(SceSize args, void *argp)
{
	(void)args;
	/* Stay off Core 0 (where SceShell renders and runs watchdogs), matching worker_thread */
	sceKernelChangeThreadCpuAffinityMask(sceKernelGetThreadId(),
	                                     SCE_KERNEL_CPU_MASK_USER_1 | SCE_KERNEL_CPU_MASK_USER_2);
	par_arg_t *pa = *(par_arg_t **)argp;
	par_ctx_t *ctx = pa->ctx;
	int id = pa->id;
	DaemonHttpStream *st = NULL;
	dl_task_t cur, nxt;
	int have_cur = 0, piped = 0; /* piped: cur's request already went out behind the last body */

	while (!ctx->abort) {
		if (!have_cur) {
			sceKernelLockMutex(ctx->lock, 1, NULL);
			int r = ctx->abort ? -1 : dl_sched_take(&ctx->sched, id, plat_us(), 1, &cur);
			sceKernelUnlockMutex(ctx->lock, 1);
			if (r < 0) break;
			if (r == 0) {
				SceUInt to = 500000u;
				sceKernelWaitEventFlag(ctx->work_evf, 1u << id, SCE_EVENT_WAITOR | SCE_EVENT_WAITCLEAR, NULL, &to);
				continue;
			}
			have_cur = 1;
			piped = 0;
		}

		char rh[64];
		task_range(rh, &cur);
		int err = 0, code = 0;
		uint64_t clen = 0;
		int ok;
		if (piped) {
			ok = daemon_http_pipe_next(st, rh, &code, &clen);
			sceKernelLockMutex(ctx->lock, 1, NULL);
			if (ok) ctx->pipe_fails = 0;
			else if (++ctx->pipe_fails == PIPE_MAX_FAILS) plat_log("par pipe off, status", code);
			sceKernelUnlockMutex(ctx->lock, 1);
			if (!ok) {
				/* not the chunk's fault: ask again on a fresh request, no retry spent */
				daemon_http_close(st);
				st = NULL;
				piped = 0;
				continue;
			}
		} else {
			ok = daemon_http_range_reuse(&st, ctx->final_url, rh, &err, &code, &clen);
		}

		int have_nxt = 0;
		uint32_t got = 0;
		if (ok && st && clen == cur.len) {
			sceKernelLockMutex(ctx->lock, 1, NULL);
			ctx->socks[id] = daemon_http_sock(st);
			int stop_now = ctx->abort;
			/* a Connection: close answer has no next request to queue behind it */
			if (!stop_now && ctx->pipe_fails < PIPE_MAX_FAILS && daemon_http_keep_alive(st))
				have_nxt = dl_sched_take(&ctx->sched, id, plat_us(), 0, &nxt) == 1;
			sceKernelUnlockMutex(ctx->lock, 1);
			if (have_nxt) {
				char nrh[64];
				task_range(nrh, &nxt);
				if (!daemon_http_pipe_send(st, ctx->final_url, nrh)) {
					sceKernelLockMutex(ctx->lock, 1, NULL);
					dl_sched_fail(&ctx->sched, id, nxt.chunk_idx, 0);
					sceKernelSetEventFlag(ctx->work_evf, (1u << DL_MAX_WORKERS) - 1u);
					sceKernelUnlockMutex(ctx->lock, 1);
					have_nxt = 0;
				}
			}
			if (!stop_now) {
				unsigned char *dst = ctx->bufs + (size_t)cur.buf_idx * DL_CHUNK_SZ;
				while (got < cur.len && !ctx->abort) {
					int n = daemon_http_read(st, dst + got, (size_t)(cur.len - got));
					if (n <= 0) break;
					got += (uint32_t)n;
				}
			}
		}
		DaemonHttpStream *close_st = NULL;
		if (got != cur.len && st) {
			close_st = st;
			st = NULL;
		}

		sceKernelLockMutex(ctx->lock, 1, NULL);
		ctx->socks[id] = -1;
		int do_abort = -1;
		if (got == cur.len && !ctx->abort) {
			int winner = 0;
			dl_sched_done(&ctx->sched, id, cur.chunk_idx, cur.is_hedge, &winner, &do_abort);
			if (do_abort >= 0 && ctx->socks[do_abort] >= 0) sceNetSocketAbort(ctx->socks[do_abort], 0);
			if (winner) sceKernelSetEventFlag(ctx->write_evf, 1);
		} else {
			if (!ctx->logged_fail && !ctx->abort) {
				ctx->logged_fail = 1;
				plat_log("par fail err", err);
				plat_log("par fail code", code);
				plat_log("par fail got", (int64_t)got);
			}
			dl_sched_fail(&ctx->sched, id, cur.chunk_idx, cur.is_hedge);
			/* the queued request died with the socket */
			if (have_nxt) dl_sched_fail(&ctx->sched, id, nxt.chunk_idx, 0);
			if (ctx->sched.failed) sceKernelSetEventFlag(ctx->write_evf, 1);
			sceKernelSetEventFlag(ctx->work_evf, (1u << DL_MAX_WORKERS) - 1u);
			have_nxt = 0;
		}
		sceKernelUnlockMutex(ctx->lock, 1);
		/* Close after clearing ctx->socks[id] so a reused FD can never be aborted as this worker. */
		if (close_st) daemon_http_close(close_st);

		have_cur = have_nxt;
		piped = have_nxt;
		if (have_nxt) cur = nxt;
	}

	sceKernelLockMutex(ctx->lock, 1, NULL);
	ctx->socks[id] = -1;
	sceKernelUnlockMutex(ctx->lock, 1);
	if (st) daemon_http_close(st);
	return sceKernelExitThread(0);
}

static int dl_get_parallel(const char *url, const char *part, int64_t have, dl_progress cb, void *user, int *status)
{
	static char final_url[2048];
	final_url[0] = 0;
	int err = 0, code = 0;
	uint64_t clen = 0, total = 0;
	DaemonHttpStream *probe = daemon_http_open_ex(url, "GET", "bytes=0-0", &err, &code, &clen, &total,
	                                              final_url, sizeof(final_url));
	if (probe) daemon_http_close(probe);
	if (status && code) *status = code;
	if (code == 416) return DL_E_FALLBACK;
	if (code != 206 || !final_url[0] || total < PAR_MIN_TOTAL || (uint64_t)have >= total)
		return DL_E_FALLBACK;

	unsigned char *bufs = (unsigned char *)plat_alloc((size_t)DL_TOTAL_BUFS * DL_CHUNK_SZ);
	if (!bufs) return DL_E_FALLBACK;

	int out = plat_open(part, PLAT_A);
	if (out < 0) { plat_log("dl_par open file err", out); plat_free(bufs); return DL_E_IO; }

	plat_log("par start MB", (int64_t)(total >> 20));
	if (cb && cb((uint64_t)have, total, user)) { plat_close(out); plat_free(bufs); return DL_E_CANCEL; }

	par_ctx_t ctx;
	memset(&ctx, 0, sizeof(ctx));
	ctx.final_url = final_url;
	ctx.bufs = bufs;
	for (int i = 0; i < DL_MAX_WORKERS; i++) ctx.socks[i] = -1;
	dl_sched_init(&ctx.sched, (uint64_t)have, total, DL_CHUNK_SZ);
	ctx.lock = sceKernelCreateMutex("vf_par_lk", 0, 0, NULL);
	ctx.work_evf = sceKernelCreateEventFlag("vf_par_wk", 0, 0, NULL);
	ctx.write_evf = sceKernelCreateEventFlag("vf_par_wr", 0, 0, NULL);
	if (ctx.lock < 0 || ctx.work_evf < 0 || ctx.write_evf < 0) {
		if (ctx.lock >= 0) sceKernelDeleteMutex(ctx.lock);
		if (ctx.work_evf >= 0) sceKernelDeleteEventFlag(ctx.work_evf);
		if (ctx.write_evf >= 0) sceKernelDeleteEventFlag(ctx.write_evf);
		plat_close(out);
		plat_free(bufs);
		return DL_E_FALLBACK;
	}

	par_arg_t args[DL_MAX_WORKERS];
	par_arg_t *ptrs[DL_MAX_WORKERS];
	SceUID tids[DL_MAX_WORKERS];
	int started = 0;
	for (int i = 0; i < DL_MAX_WORKERS; i++) {
		args[i].ctx = &ctx;
		args[i].id = i;
		ptrs[i] = &args[i];
		SceUID th = sceKernelCreateThread("vitaforge_dl", par_worker, BG_PRIO, 0x8000, 0, 0, NULL);
		if (th < 0) break;
		if (sceKernelStartThread(th, sizeof(ptrs[i]), &ptrs[i]) < 0) { sceKernelDeleteThread(th); break; }
		tids[started++] = th;
	}
	if (started == 0) {
		sceKernelDeleteMutex(ctx.lock);
		sceKernelDeleteEventFlag(ctx.work_evf);
		sceKernelDeleteEventFlag(ctx.write_evf);
		plat_close(out);
		plat_free(bufs);
		return DL_E_FALLBACK;
	}

	int rc = DL_E_NET;
	int64_t start_have = have;
	uint64_t win_us = plat_us(), last_prog_us = win_us, write_us = 0, cb_us = 0, win_bytes = 0;
	for (;;) {
		int buf_idx = -1;
		uint64_t off = 0;
		uint32_t len = 0;
		sceKernelLockMutex(ctx.lock, 1, NULL);
		int ready = dl_sched_peek_ready(&ctx.sched, &buf_idx, &off, &len);
		int finished = dl_sched_finished(&ctx.sched);
		int failed = ctx.sched.failed;
		sceKernelUnlockMutex(ctx.lock, 1);

		if (ready) {
			unsigned char *src = bufs + (size_t)buf_idx * DL_CHUNK_SZ;
			uint64_t t0 = plat_us();
			int w = plat_write(out, src, len);
			write_us += plat_us() - t0;
			if (w != (int)len) { plat_log("dl_par write err", w); rc = DL_E_IO; break; }
			if (dl_on_data) dl_on_data(src, len, off);
			have += (int64_t)len;
			win_bytes += len;
			last_prog_us = plat_us();
			sceKernelLockMutex(ctx.lock, 1, NULL);
			dl_sched_release_written(&ctx.sched);
			sceKernelSetEventFlag(ctx.work_evf, (1u << DL_MAX_WORKERS) - 1u);
			sceKernelUnlockMutex(ctx.lock, 1);
		} else if (finished) {
			rc = DL_OK;
			break;
		} else if (failed) {
			rc = DL_E_NET;
			break;
		} else {
			SceUInt to = 500000u;
			sceKernelWaitEventFlag(ctx.write_evf, 1, SCE_EVENT_WAITOR | SCE_EVENT_WAITCLEAR, NULL, &to);
		}

		{
			uint64_t t0 = plat_us();
			int stop = cb && cb((uint64_t)have, total, user);
			cb_us += plat_us() - t0;
			if (stop) { rc = DL_E_CANCEL; break; }
		}

		uint64_t now = plat_us();
		if (now - last_prog_us > STALL_US) {
			plat_log("par stall: aborting workers", (int)((now - last_prog_us) / 1000000u));
			rc = DL_E_NET;
			break;
		}
		if (now - win_us >= 10000000u) {
			sceKernelLockMutex(ctx.lock, 1, NULL);
			int nw = dl_sched_adapt(&ctx.sched, win_bytes, (now - win_us) / 1000u);
			uint32_t hedges = ctx.sched.hedges;
			sceKernelSetEventFlag(ctx.work_evf, (1u << DL_MAX_WORKERS) - 1u);
			sceKernelUnlockMutex(ctx.lock, 1);
			plat_log_hold(1);
			plat_log("perf dl KB", (int64_t)(win_bytes >> 10));
			plat_log("perf dl workers", nw);
			plat_log("perf dl hedges", hedges);
			plat_log("perf dl write ms", (int64_t)(write_us / 1000));
			plat_log("perf dl cb ms", (int64_t)(cb_us / 1000));
			plat_log_hold(0);
			win_us = now; write_us = cb_us = win_bytes = 0;
		}
	}

	sceKernelLockMutex(ctx.lock, 1, NULL);
	ctx.abort = 1;
	for (int i = 0; i < DL_MAX_WORKERS; i++)
		if (ctx.socks[i] >= 0) sceNetSocketAbort(ctx.socks[i], 0);
	sceKernelSetEventFlag(ctx.work_evf, (1u << DL_MAX_WORKERS) - 1u);
	sceKernelUnlockMutex(ctx.lock, 1);

	for (int i = 0; i < started; i++) {
		sceKernelWaitThreadEnd(tids[i], NULL, NULL);
		sceKernelDeleteThread(tids[i]);
	}
	sceKernelDeleteMutex(ctx.lock);
	sceKernelDeleteEventFlag(ctx.work_evf);
	sceKernelDeleteEventFlag(ctx.write_evf);
	plat_close(out);
	plat_free(bufs);
	/* 0 bytes written on a network/alloc failure: let single-stream dl_get take over */
	if (rc == DL_E_NET && have == start_have) return DL_E_FALLBACK;
	return rc;
}

int dl_get(const char *url, const char *part, dl_progress cb, void *user, int *status)
{
	if (net_up()) return DL_E_NET;
	int64_t have = plat_file_size(part);
	if (have < 0) have = 0;

	/* Adaptive parallel keep-alive path for >=4 MiB Range-capable files; falls back cleanly */
	{
		int prc = dl_get_parallel(url, part, have, cb, user, status);
		if (prc != DL_E_FALLBACK) return prc;
	}
	have = plat_file_size(part);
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
	if (out < 0) { plat_log("dl_get open file err", out); rc = DL_E_IO; plat_free(rbuf); goto done; }
	/* show the progress notification and check cancel right after 200/206, not after the first 128 KiB */
	if (cb && cb((uint64_t)have, total, user)) { rc = DL_E_CANCEL; plat_free(rbuf); goto done; }
	uint64_t win_us = plat_us(), read_us = 0, write_us = 0, cb_us = 0, win_bytes = 0;
	for (;;) {
		/* TLS hands back one record (<=16 KiB) per read: gather a full buffer per disk write,
		 * but flush after 1 s on slow links so notification, .state and cancel stay responsive */
		int fill = 0, n = 0;
		uint64_t gather_t0 = plat_us();
		while (fill < RBUF_SZ) {
			uint64_t t0 = plat_us();
			n = daemon_http_read(s, rbuf + fill, RBUF_SZ - fill);
			uint64_t t1 = plat_us();
			read_us += t1 - t0;
			if (n <= 0) break;
			fill += n;
			__atomic_store_n(&wd_rx_us, sceKernelGetProcessTimeWide(), __ATOMIC_RELAXED);
			if (t1 - gather_t0 >= 1000000u) break;
		}
		if (fill) {
			uint64_t t0 = plat_us();
			int w = plat_write(out, rbuf, (uint32_t)fill);
			write_us += plat_us() - t0;
			if (w != fill) { plat_log("dl_get write err", w); rc = DL_E_IO; break; }
			if (dl_on_data) dl_on_data(rbuf, (uint32_t)fill, (uint64_t)have);
			have += fill;
			win_bytes += (uint64_t)fill;
		}
		if (n < 0) break; /* bytes already read are on disk, so the retry resumes after them */
		/* a clean close short of the known size is a cut connection: retryable, never a finished file */
		if (n == 0 && fill < RBUF_SZ) { rc = (total && (uint64_t)have < total) ? DL_E_NET : DL_OK; break; }
		{
			uint64_t t0 = plat_us();
			int stop = cb && cb((uint64_t)have, total, user);
			cb_us += plat_us() - t0;
			if (stop) { rc = DL_E_CANCEL; break; }
		}
		uint64_t now = plat_us();
		if (now - win_us >= 10000000u) {
			plat_log_hold(1);
			plat_log("perf dl KB", (int64_t)(win_bytes >> 10));
			plat_log("perf dl read ms", (int64_t)(read_us / 1000));
			plat_log("perf dl write ms", (int64_t)(write_us / 1000));
			plat_log("perf dl cb ms", (int64_t)(cb_us / 1000));
			plat_log_hold(0);
			win_us = now; read_us = write_us = cb_us = win_bytes = 0;
		}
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
