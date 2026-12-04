/* dl.h over BearSSL 0.6 + SceNet (tls_http.h), usable directly from SceShell.
 * Zero SceHttp / SceSsl / SceLibc dependency — supports modern TLS 1.2 + ECDSA + ChaCha20/AES-GCM. */
#include "dl.h"
#include "plat.h"
#include "tls_http.h"
#include <psp2/net/net.h>
#include <psp2/sysmodule.h>
#include <string.h>

#define NET_MEM (128 * 1024)
#define RBUF_SZ (16 * 1024)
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
	while (left) {
		int n = daemon_http_read(s, buf, cap);
		if (n <= 0) goto done;
		if ((uint64_t)n > left) n = (int)left;
		if (sink(buf, n, user)) { rc = DL_E_CANCEL; goto done; }
		left -= (uint64_t)n;
	}
	rc = DL_OK;
done:
	daemon_http_close(s);
	return rc;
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
		int n = daemon_http_read(s, rbuf, RBUF_SZ);
		if (n < 0) break;
		/* a clean close short of the known size is a cut connection: retryable, never a finished file */
		if (n == 0) { rc = (total && (uint64_t)have < total) ? DL_E_NET : DL_OK; break; }
		if (plat_write(out, rbuf, (uint32_t)n) != n) { rc = DL_E_IO; break; }
		have += n;
		if (cb && cb((uint64_t)have, total, user)) { rc = DL_E_CANCEL; break; }
	}
	plat_free(rbuf);
done:
	if (out >= 0) plat_close(out);
	daemon_http_close(s);
	return rc;
}
