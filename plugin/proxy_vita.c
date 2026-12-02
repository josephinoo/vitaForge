/* Loopback HTTP proxy inside SceShell: SceDownload asks 127.0.0.1 for /dl/<id>.jpg,
 * we fetch the job's real (HTTPS, redirecting) URL with sceHttp and relay it. */
#include "bgproxy.h"
#include "dl.h"
#include "plat.h"
#include "proxy_vita.h"
#include "tls_http.h"
#include <psp2/kernel/clib.h>
#include <psp2/kernel/threadmgr.h>
#include <psp2/net/net.h>
#include <string.h>

/* 4 connections at once (concurrent Data + VPK transfers and probes) */
#define SLOTS 4
typedef struct {
	int sock;
	char req[2048], job[4096], url[2048], dest[512], head[512];
	unsigned char io[32 * 1024];
} slot_t;
static volatile int active_slots;
static char qdir_[128];

static int send_all(int s, const void *p, int n)
{
	while (n > 0) {
		int w = sceNetSend(s, p, (unsigned)n, 0);
		if (w <= 0) return -1;
		p = (const char *)p + w;
		n -= w;
	}
	return 0;
}

typedef struct { slot_t *s; int head_len; int sent_head; } relay_t;

static int relay(const void *data, int n, void *u)
{
	relay_t *r = u;
	if (!r->sent_head) { /* only promise a body once upstream has produced one */
		if (send_all(r->s->sock, r->s->head, r->head_len)) return -1;
		r->sent_head = 1;
	}
	return send_all(r->s->sock, data, n);
}

/* archive.org throttles each socket (~15-25 KB/s): fetch 4 x 128 KB ranges in parallel from the
 * resolved storage node and forward them in order (PSVitaHub's IA accelerator). One job at a time. */
#define PAR_N 4
#define PAR_CHUNK (128 * 1024)
static volatile int par_busy;
static char par_url[2048];

typedef struct { uint64_t start, len; unsigned char *buf; int ok; } part_t;

static void range_hdr(char *out, uint64_t a, uint64_t b)
{
	char t[24]; int i;
	strcpy(out, "bytes=");
	for (int k = 0; k < 2; k++) {
		uint64_t v = k ? b : a;
		i = 24; t[--i] = 0;
		do { t[--i] = (char)('0' + v % 10); v /= 10; } while (v);
		strcpy(out + strlen(out), t + i);
		if (!k) strcpy(out + strlen(out), "-");
	}
}

static int part_thread(SceSize args, void *argp)
{
	part_t *p = *(part_t **)argp;
	char rh[64];
	range_hdr(rh, p->start, p->start + p->len - 1);
	for (int attempt = 0; attempt < 3 && !p->ok; attempt++) {
		if (attempt) sceKernelDelayThread(attempt * 500 * 1000);
		int err = 0, code = 0;
		uint64_t cl = 0, tl = 0;
		DaemonHttpStream *h = daemon_http_open(par_url, "GET", rh, &err, &code, &cl, &tl);
		if (!h) continue;
		uint64_t got = 0;
		while (code == 206 && got < p->len) {
			int n = daemon_http_read(h, p->buf + got, (size_t)(p->len - got));
			if (n <= 0) break;
			got += (uint64_t)n;
		}
		daemon_http_close(h);
		p->ok = got == p->len;
	}
	return sceKernelExitThread(0);
}

/* Streams [pos, end] in parallel rounds; returns where it stopped so the caller resumes 1-conn. */
static uint64_t par_stream(const char *url, uint64_t pos, uint64_t end, relay_t *out)
{
	if (!sceClibStrstr(url, "archive.org") || end - pos + 1 < 4 * PAR_CHUNK || par_busy) return pos;
	par_busy = 1;
	int err = 0, code = 0;
	uint64_t cl = 0, tl = 0;
	DaemonHttpStream *h = daemon_http_open_ex(url, "HEAD", NULL, &err, &code, &cl, &tl, par_url, sizeof(par_url));
	if (h) daemon_http_close(h);
	unsigned char *mem = (code >= 200 && code < 400 && par_url[0]) ? (unsigned char *)plat_alloc(PAR_N * PAR_CHUNK) : NULL;
	plat_log("par start", mem ? code : -code);
	while (mem && pos <= end) {
		part_t parts[PAR_N];
		part_t *pp[PAR_N];
		SceUID tid[PAR_N];
		int n = 0;
		for (uint64_t at = pos; n < PAR_N && at <= end; n++) {
			uint64_t len = end - at + 1 < PAR_CHUNK ? end - at + 1 : PAR_CHUNK;
			parts[n] = (part_t){ at, len, mem + n * PAR_CHUNK, 0 };
			pp[n] = &parts[n];
			tid[n] = sceKernelCreateThread("vitaforge_par", part_thread, 0x10000100, 0x6000, 0, 0, NULL);
			if (tid[n] < 0) break;
			if (sceKernelStartThread(tid[n], sizeof(pp[n]), &pp[n]) < 0) { sceKernelDeleteThread(tid[n]); break; }
			at += len;
		}
		int failed = n == 0;
		for (int i = 0; i < n; i++) { /* always reap every thread before touching the buffers again */
			sceKernelWaitThreadEnd(tid[i], NULL, NULL);
			sceKernelDeleteThread(tid[i]);
			if (failed || !parts[i].ok) { failed = 1; continue; }
			if (relay(parts[i].buf, (int)parts[i].len, out)) { pos = end + 1; failed = 1; continue; } /* client gone */
			pos += parts[i].len;
		}
		if (failed) break;
	}
	if (mem) plat_free(mem);
	plat_log("par stop", (int)(pos >> 10));
	par_busy = 0;
	return pos;
}

static void serve(slot_t *s)
{
	static const char nf[] = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
	int got = 0;
	while (got < (int)sizeof(s->req) - 1) {
		int n = sceNetRecv(s->sock, s->req + got, sizeof(s->req) - 1 - got, 0);
		if (n <= 0) return;
		got += n;
		s->req[got] = 0;
		if (sceClibStrstr(s->req, "\r\n\r\n")) break;
	}
	static const char pong[] = "HTTP/1.1 200 OK\r\nX-VitaForge-BG: 1\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK";
	if (!strncmp(s->req, "GET /ping ", 10)) {
		send_all(s->sock, pong, sizeof(pong) - 1);
		return;
	}
	preq_t r;
	uint64_t size;
	if (proxy_parse(s->req, &r) || bg_peek(qdir_, r.id, s->job, sizeof(s->job), s->url, sizeof(s->url), s->dest, sizeof(s->dest), &size)) {
		send_all(s->sock, nf, sizeof(nf) - 1);
		return;
	}
	int len = proxy_reply(&r, size, s->head, sizeof(s->head));
	if (len < 0) { send_all(s->sock, nf, sizeof(nf) - 1); return; }
	if (r.head) { send_all(s->sock, s->head, len); return; }
	relay_t out = { s, len, 0 };
	uint64_t end = r.has_range && r.has_end && r.end < size ? r.end : size - 1;
	uint64_t start = r.has_range ? r.start : 0;
	uint64_t pos = par_stream(s->url, start, end, &out);
	if (pos > end) return; /* done, or the client hung up */
	int rc = dl_stream(s->url, r.has_range || pos > 0, pos, end, s->io, sizeof(s->io), relay, &out);
	plat_log("proxy stream rc", rc);
}

static int client_thread(SceSize args, void *argp)
{
	slot_t *s = *(slot_t **)argp;
	serve(s);
	sceNetSocketClose(s->sock);
	plat_free(s);
	active_slots--;
	return sceKernelExitDeleteThread(0);
}

static int listen_thread(SceSize args, void *argp)
{
	int ls = sceNetSocket("vitaforge_prx", SCE_NET_AF_INET, SCE_NET_SOCK_STREAM, 0);
	SceNetSockaddrIn a;
	memset(&a, 0, sizeof(a));
	a.sin_len = sizeof(a);
	a.sin_family = SCE_NET_AF_INET;
	a.sin_port = sceNetHtons(PROXY_PORT);
	a.sin_addr.s_addr = sceNetHtonl(0x7F000001); /* loopback only */
	int b = ls < 0 ? ls : sceNetBind(ls, (SceNetSockaddr *)&a, sizeof(a));
	int l = b < 0 ? b : sceNetListen(ls, 4);
	plat_log("proxy listen", l);
	if (l < 0) { if (ls >= 0) sceNetSocketClose(ls); return sceKernelExitDeleteThread(0); }
	for (;;) {
		int c = sceNetAccept(ls, NULL, NULL);
		if (c < 0) { sceKernelDelayThread(1000 * 1000); continue; }
		if (active_slots >= SLOTS) { sceNetSocketClose(c); continue; }
		slot_t *s = (slot_t *)plat_alloc(sizeof(slot_t));
		if (!s) { sceNetSocketClose(c); continue; }
		memset(s, 0, sizeof(*s));
		SceUID t = sceKernelCreateThread("vitaforge_prx_c", client_thread, 0x10000100, 0x8000, 0, 0, NULL);
		if (t < 0) { plat_free(s); sceNetSocketClose(c); continue; }
		active_slots++;
		s->sock = c;
		if (sceKernelStartThread(t, sizeof(s), &s) < 0) {
			sceKernelDeleteThread(t);
			plat_free(s);
			sceNetSocketClose(c);
			active_slots--;
		}
	}
}

int proxy_start(const char *qdir)
{
	strncpy(qdir_, qdir, sizeof(qdir_) - 1);
	if (dl_init()) return -1;
	SceUID t = sceKernelCreateThread("vitaforge_prx", listen_thread, 0x10000100, 0x4000, 0, 0, NULL);
	return t < 0 ? t : sceKernelStartThread(t, 0, NULL);
}
