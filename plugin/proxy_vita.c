/* Loopback HTTP proxy inside SceShell: SceDownload asks 127.0.0.1 for /dl/<id>.jpg,
 * we fetch the job's real (HTTPS, redirecting) URL with sceHttp and relay it. */
#include "bgproxy.h"
#include "dl.h"
#include "plat.h"
#include "proxy_vita.h"
#include <psp2/kernel/clib.h>
#include <psp2/kernel/threadmgr.h>
#include <psp2/kernel/processmgr.h>
#include <psp2/net/net.h>
#include <string.h>

/* 4 connections at once (concurrent Data + VPK transfers and probes) */
#define SLOTS 4
typedef struct {
	int sock;
	char req[2048], job[4096], url[2048], dest[512], head[512];
	unsigned char io[32 * 1024];
} slot_t;
static int active_slots; /* touched by the listener and every client thread: __atomic only */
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

typedef struct { slot_t *s; int head_len; int sent_head; uint64_t bytes; } relay_t;

static int relay(const void *data, int n, void *u)
{
	relay_t *r = u;
	if (!r->sent_head) { /* only promise a body once upstream has produced one */
		if (send_all(r->s->sock, r->s->head, r->head_len)) return -1;
		r->sent_head = 1;
	}
	r->bytes += (uint64_t)n;
	return send_all(r->s->sock, data, n);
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
	if (proxy_parse(s->req, &r)) { plat_log("proxy bad request", got); send_all(s->sock, nf, sizeof(nf) - 1); return; }
	if (bg_peek(qdir_, r.id, s->job, sizeof(s->job), s->url, sizeof(s->url), s->dest, sizeof(s->dest), &size)) {
		plat_log("proxy unknown job", 0);
		send_all(s->sock, nf, sizeof(nf) - 1);
		return;
	}
	int len = proxy_reply(&r, size, s->head, sizeof(s->head));
	if (len < 0) { send_all(s->sock, nf, sizeof(nf) - 1); return; }
	if (r.head) { send_all(s->sock, s->head, len); return; }
	relay_t out = { s, len, 0 };
	uint64_t end = r.has_range && r.has_end && r.end < size ? r.end : size - 1;
	uint64_t from = r.has_range ? r.start : 0, sent = 0;
	uint64_t t0 = sceKernelGetProcessTimeWide();
	int rc = dl_stream_ia(s->url, from, end, relay, &out, &sent);
	uint64_t ia_bytes = out.bytes;
	/* PSVitaHub's fallback: any failed block continues on one connection from the exact byte */
	if (rc == DL_E_NET)
		rc = dl_stream(s->url, r.has_range || sent, from + sent, end, s->io, sizeof(s->io), relay, &out);
	plat_log("proxy stream rc", rc);
	/* speed per request, to find where background downloads lose time */
	uint64_t ms = (sceKernelGetProcessTimeWide() - t0) / 1000;
	plat_log("proxy KB sent", (int)(out.bytes / 1024));
	plat_log("proxy KB/s", ms ? (int)(out.bytes * 1000 / 1024 / ms) : 0);
	plat_log("proxy KB via ia4x", (int)(ia_bytes / 1024));
}

static int client_thread(SceSize args, void *argp)
{
	slot_t *s = *(slot_t **)argp;
	serve(s);
	sceNetSocketClose(s->sock);
	plat_free(s);
	__atomic_fetch_sub(&active_slots, 1, __ATOMIC_SEQ_CST);
	return sceKernelExitDeleteThread(0);
}

static int listen_thread(SceSize args, void *argp)
{
	/* PSVitaHub: after sleep/resume the listener can break for good, so on any
	 * bind or accept failure close it and bind again instead of exiting */
	for (;;) {
	int ls = sceNetSocket("vitaforge_prx", SCE_NET_AF_INET, SCE_NET_SOCK_STREAM, 0);
	SceNetSockaddrIn a;
	memset(&a, 0, sizeof(a));
	a.sin_len = sizeof(a);
	a.sin_family = SCE_NET_AF_INET;
	a.sin_port = sceNetHtons(PROXY_PORT);
	a.sin_addr.s_addr = sceNetHtonl(0x7F000001); /* loopback only */
	int reuse = 1;
	if (ls >= 0) sceNetSetsockopt(ls, SCE_NET_SOL_SOCKET, SCE_NET_SO_REUSEADDR, &reuse, sizeof(reuse));
	int b = ls < 0 ? ls : sceNetBind(ls, (SceNetSockaddr *)&a, sizeof(a));
	int l = b < 0 ? b : sceNetListen(ls, 8);
	plat_log("proxy listen", l);
	if (l < 0) { if (ls >= 0) sceNetSocketClose(ls); sceKernelDelayThread(2000 * 1000); continue; }
	for (;;) {
		int c = sceNetAccept(ls, NULL, NULL);
		if (c < 0) { plat_log("proxy accept failed, rebinding", c); sceKernelDelayThread(1500 * 1000); break; }
		/* a stuck client must not hold a slot forever: SceDownload retries a dropped connection */
		int rcv = 20 * 1000 * 1000, snd = 60 * 1000 * 1000;
		sceNetSetsockopt(c, SCE_NET_SOL_SOCKET, SCE_NET_SO_RCVTIMEO, &rcv, sizeof(rcv));
		sceNetSetsockopt(c, SCE_NET_SOL_SOCKET, SCE_NET_SO_SNDTIMEO, &snd, sizeof(snd));
		/* PSVitaHub: hand a whole 128 KB block to SceDownload without stalling on its reads */
		int sndbuf = 256 * 1024, nodelay = 1;
		sceNetSetsockopt(c, SCE_NET_SOL_SOCKET, SCE_NET_SO_SNDBUF, &sndbuf, sizeof(sndbuf));
		sceNetSetsockopt(c, SCE_NET_IPPROTO_TCP, SCE_NET_TCP_NODELAY, &nodelay, sizeof(nodelay));
		if (__atomic_load_n(&active_slots, __ATOMIC_SEQ_CST) >= SLOTS) {
			plat_log("proxy full, refused", active_slots);
			sceNetSocketClose(c);
			continue;
		}
		slot_t *s = (slot_t *)plat_alloc(sizeof(slot_t));
		if (!s) { sceNetSocketClose(c); continue; }
		memset(s, 0, sizeof(*s));
		SceUID t = sceKernelCreateThread("vitaforge_prx_c", client_thread, PROXY_PRIO, 0x8000, 0, 0, NULL);
		if (t < 0) { plat_free(s); sceNetSocketClose(c); continue; }
		__atomic_fetch_add(&active_slots, 1, __ATOMIC_SEQ_CST);
		s->sock = c;
		if (sceKernelStartThread(t, sizeof(s), &s) < 0) {
			sceKernelDeleteThread(t);
			plat_free(s);
			sceNetSocketClose(c);
			__atomic_fetch_sub(&active_slots, 1, __ATOMIC_SEQ_CST);
		}
	}
	sceNetSocketClose(ls);
	}
}

int proxy_start(const char *qdir)
{
	strncpy(qdir_, qdir, sizeof(qdir_) - 1);
	if (dl_init()) return -1;
	SceUID t = sceKernelCreateThread("vitaforge_prx", listen_thread, PROXY_PRIO, 0x4000, 0, 0, NULL);
	return t < 0 ? t : sceKernelStartThread(t, 0, NULL);
}
