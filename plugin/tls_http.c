#include "tls_http.h"
#include "plat.h"

#include <bearssl.h>
#include <psp2/io/fcntl.h>
#include <psp2/kernel/clib.h>
#include <psp2/kernel/processmgr.h>
#include <psp2/kernel/rng.h>
#include <psp2/kernel/threadmgr.h>
#include <psp2/net/net.h>

#include <stdlib.h>
#include <string.h>

/* ==================== Permissive X.509 Engine (RSA + ECDSA Leaf Key Extractor) ==================== */

typedef struct {
    const br_x509_class* vtable;
    br_x509_decoder_context dec;
    int gotLeaf;
    int inLeaf;
    br_x509_pkey pkey;
    uint8_t keyBuf[1024];
} NoVerifyX509;

static void nv_start_chain(const br_x509_class** ctx, const char* server_name) {
    (void)server_name;
    NoVerifyX509* x = (NoVerifyX509*)ctx;
    x->gotLeaf = 0;
    x->inLeaf = 0;
    sceClibMemset(&x->pkey, 0, sizeof(x->pkey));
}

static void nv_start_cert(const br_x509_class** ctx, uint32_t length) {
    (void)length;
    NoVerifyX509* x = (NoVerifyX509*)ctx;
    if (!x->gotLeaf) {
        br_x509_decoder_init(&x->dec, NULL, NULL);
        x->inLeaf = 1;
    } else {
        x->inLeaf = 0;
    }
}

static void nv_append(const br_x509_class** ctx, const unsigned char* buf, size_t len) {
    NoVerifyX509* x = (NoVerifyX509*)ctx;
    if (x->inLeaf) {
        br_x509_decoder_push(&x->dec, buf, len);
    }
}

static void nv_end_cert(const br_x509_class** ctx) {
    NoVerifyX509* x = (NoVerifyX509*)ctx;
    if (!x->inLeaf) return;
    x->inLeaf = 0;
    br_x509_pkey* pk = br_x509_decoder_get_pkey(&x->dec);
    if (pk) {
        x->pkey.key_type = pk->key_type;
        if (pk->key_type == BR_KEYTYPE_RSA) {
            size_t nlen = pk->key.rsa.nlen;
            size_t elen = pk->key.rsa.elen;
            if (nlen + elen <= sizeof(x->keyBuf)) {
                sceClibMemcpy(x->keyBuf, pk->key.rsa.n, nlen);
                sceClibMemcpy(x->keyBuf + nlen, pk->key.rsa.e, elen);
                x->pkey.key.rsa.n = x->keyBuf;
                x->pkey.key.rsa.nlen = nlen;
                x->pkey.key.rsa.e = x->keyBuf + nlen;
                x->pkey.key.rsa.elen = elen;
                x->gotLeaf = 1;
            }
        } else if (pk->key_type == BR_KEYTYPE_EC) {
            size_t qlen = pk->key.ec.qlen;
            if (qlen <= sizeof(x->keyBuf)) {
                sceClibMemcpy(x->keyBuf, pk->key.ec.q, qlen);
                x->pkey.key.ec.curve = pk->key.ec.curve;
                x->pkey.key.ec.q = x->keyBuf;
                x->pkey.key.ec.qlen = qlen;
                x->gotLeaf = 1;
            }
        }
    }
}

static unsigned nv_end_chain(const br_x509_class** ctx) {
    NoVerifyX509* x = (NoVerifyX509*)ctx;
    return x->gotLeaf ? 0 : BR_ERR_X509_EMPTY_CHAIN;
}

static const br_x509_pkey* nv_get_pkey(const br_x509_class* const* ctx, unsigned* usages) {
    const NoVerifyX509* x = (const NoVerifyX509*)ctx;
    if (usages) *usages = BR_KEYTYPE_KEYX | BR_KEYTYPE_SIGN;
    return x->gotLeaf ? &x->pkey : NULL;
}

static const br_x509_class kNoVerifyX509Vtable = {
    sizeof(NoVerifyX509),
    nv_start_chain,
    nv_start_cert,
    nv_append,
    nv_end_cert,
    nv_end_chain,
    nv_get_pkey
};

/* ==================== Low-level SceNet Socket & BearSSL IO ==================== */

struct DaemonHttpStream {
    int sock;
    int isTls;
    int chunked;
    uint64_t chunkRem;
    int chunkEof;
    int keepAlive;
    uint64_t bodyRem;
    char host[256];
    uint16_t port;
    br_ssl_client_context sc;
    NoVerifyX509 x509;
    br_sslio_context ioc;
    uint8_t iobuf[BR_SSL_BUFSIZE_BIDI];
    uint8_t preBuf[4096];
    size_t prePos;
    size_t preLen;
};

static int sock_read_cb(void* ctx, unsigned char* buf, size_t len) {
    int sock = *(int*)ctx;
    int n = sceNetRecv(sock, buf, (unsigned int)len, 0);
    if (n <= 0) return -1;
    return n;
}

static int sock_write_cb(void* ctx, const unsigned char* buf, size_t len) {
    int sock = *(int*)ctx;
    int n = sceNetSend(sock, buf, (unsigned int)len, 0);
    if (n <= 0) return -1;
    return n;
}

static const char* find_ci(const char* hay, const char* needle);

/* A header line the response parser reads (case-insensitive name match). */
static int is_needed_header(const char* line, size_t n) {
    static const char* const keep[] = { "location:", "content-length:", "content-range:", "transfer-encoding:", "connection:" };
    for (size_t k = 0; k < sizeof(keep) / sizeof(keep[0]); ++k) {
        size_t kl = strlen(keep[k]), i = 0;
        while (i < kl && i < n && (line[i] | 0x20) == keep[k][i]) ++i;
        if (i == kl) return 1;
    }
    return 0;
}

/* Drops complete header lines the parser never reads, keeping the status line, the four headers it
 * looks up, and any unfinished last line. Returns the new length (== len when nothing could go). */
static size_t keep_needed_headers(char* buf, size_t len) {
    size_t in = 0, out = 0;
    int first = 1;
    while (in < len) {
        size_t n = 0;
        while (in + n < len && buf[in + n] != '\n') ++n;
        if (in + n == len) break; /* unfinished line: always kept */
        ++n;
        int want = first || is_needed_header(buf + in, n);
        if (want) {
            memmove(buf + out, buf + in, n);
            out += n;
        }
        first = 0;
        in += n;
    }
    memmove(buf + out, buf + in, len - in);
    out += len - in;
    buf[out] = '\0';
    return out;
}

static int raw_read(DaemonHttpStream* s, void* buf, size_t len) {
    if (s->prePos < s->preLen) {
        size_t avail = s->preLen - s->prePos;
        size_t take = (avail < len) ? avail : len;
        sceClibMemcpy(buf, s->preBuf + s->prePos, take);
        s->prePos += take;
        return (int)take;
    }
    if (s->isTls) {
        int r = br_sslio_read(&s->ioc, buf, len);
        if (r < 0) {
            int err = br_ssl_engine_last_error(&s->sc.eng);
            return (err == BR_ERR_OK) ? 0 : -1;
        }
        return r;
    }
    int n = sceNetRecv(s->sock, buf, (unsigned int)len, 0);
    if (n < 0) return -1;
    return n;
}

static int raw_write_all(DaemonHttpStream* s, const void* data, size_t len) {
    if (s->isTls) {
        if (br_sslio_write_all(&s->ioc, data, len) != 0) return 0;
        return br_sslio_flush(&s->ioc) == 0;
    }
    const uint8_t* p = (const uint8_t*)data;
    size_t sent = 0;
    while (sent < len) {
        int n = sceNetSend(s->sock, p + sent, (unsigned int)(len - sent), 0);
        if (n <= 0) return 0;
        sent += (size_t)n;
    }
    return 1;
}

static char low_ch(char c) { return (c >= 'A' && c <= 'Z') ? (char)(c - 'A' + 'a') : c; }

static const char* find_ci(const char* hay, const char* needle) {
    size_t nlen = strlen(needle);
    if (nlen == 0) return hay;
    for (const char* p = hay; *p; ++p) {
        size_t i = 0;
        while (i < nlen && p[i] && low_ch(p[i]) == low_ch(needle[i])) ++i;
        if (i == nlen) return p;
    }
    return NULL;
}

static uint64_t parse_u64(const char* s) {
    uint64_t v = 0;
    while (*s == ' ' || *s == '\t') ++s;
    while (*s >= '0' && *s <= '9') {
        v = v * 10ULL + (uint64_t)(*s - '0');
        ++s;
    }
    return v;
}

static int read_range_number(const char** cursor, uint64_t* value) {
    const char* p = *cursor;
    if (*p < '0' || *p > '9') return 0;
    uint64_t result = 0;
    while (*p >= '0' && *p <= '9') {
        unsigned digit = (unsigned)(*p++ - '0');
        if (result > (UINT64_MAX - digit) / 10) return 0;
        result = result * 10 + digit;
    }
    *cursor = p;
    *value = result;
    return 1;
}

/* The 206's Content-Range must be exactly the range asked for (ported from PSVitaHub 1.4.0). */
static int validate_content_range(const char* request, const char* response,
                                  uint64_t* contentLen, uint64_t* totalLen) {
    if (!response || strncmp(request, "bytes=", 6) != 0) return 0;
    request += 6;
    uint64_t requestedStart, requestedEnd = 0;
    if (!read_range_number(&request, &requestedStart) || *request++ != '-') return 0;
    int bounded = *request != '\0';
    if (bounded && (!read_range_number(&request, &requestedEnd) || *request != '\0')) return 0;

    response += sizeof("\ncontent-range:") - 1;
    while (*response == ' ' || *response == '\t') ++response;
    if (strncmp(response, "bytes ", 6) != 0) return 0;
    response += 6;

    uint64_t start, end, total;
    if (!read_range_number(&response, &start) || *response++ != '-' ||
        !read_range_number(&response, &end) || *response++ != '/' ||
        !read_range_number(&response, &total)) return 0;
    while (*response == ' ' || *response == '\t') ++response;
    if (*response != '\r' || start != requestedStart || end < start || end >= total) return 0;

    uint64_t expectedEnd = bounded && requestedEnd < total ? requestedEnd : total - 1;
    uint64_t length = end - start + 1;
    if (end != expectedEnd || (*contentLen && *contentLen != length)) return 0;
    *contentLen = length;
    *totalLen = total;
    return 1;
}

static int parse_url(const char* url, int* isTls, char* host, size_t hostCap,
                     uint16_t* port, char* path, size_t pathCap) {
    *isTls = 0;
    *port = 80;
    const char* p = url;
    if (strncmp(p, "https://", 8) == 0) {
        *isTls = 1;
        *port = 443;
        p += 8;
    } else if (strncmp(p, "http://", 7) == 0) {
        *isTls = 0;
        *port = 80;
        p += 7;
    } else {
        return 0;
    }

    const char* slash = strchr(p, '/');
    const char* hostEnd = slash ? slash : (p + strlen(p));
    const char* colon = NULL;
    for (const char* q = p; q < hostEnd; ++q) {
        if (*q == ':') colon = q;
    }

    size_t hlen = colon ? (size_t)(colon - p) : (size_t)(hostEnd - p);
    if (hlen == 0 || hlen >= hostCap) return 0;
    sceClibMemcpy(host, p, hlen);
    host[hlen] = '\0';

    if (colon && colon + 1 < hostEnd) {
        uint64_t pt = parse_u64(colon + 1);
        if (pt > 0 && pt <= 65535) *port = (uint16_t)pt;
    }

    if (slash) {
        size_t plen = strlen(slash);
        if (plen >= pathCap) plen = pathCap - 1;
        sceClibMemcpy(path, slash, plen);
        path[plen] = '\0';
    } else {
        path[0] = '/';
        path[1] = '\0';
    }
    return 1;
}

static int resolve_ipv4(const char* host, SceNetInAddr* outAddr) {
    if (sceNetInetPton(SCE_NET_AF_INET, host, outAddr) == 1) {
        return 1;
    }
    int rid = sceNetResolverCreate("VitaHubDns", NULL, 0);
    if (rid < 0) return 0;
    int r = sceNetResolverStartNtoa(rid, host, outAddr, 0, 0, 0);
    sceNetResolverDestroy(rid);
    return r >= 0;
}

static int read_line_raw(DaemonHttpStream* s, char* line, size_t cap) {
    size_t len = 0;
    while (len + 1 < cap) {
        char ch = 0;
        int r = raw_read(s, &ch, 1);
        if (r <= 0) return -1;
        if (ch == '\n') {
            if (len > 0 && line[len - 1] == '\r') --len;
            line[len] = '\0';
            return (int)len;
        }
        line[len++] = ch;
    }
    line[len] = '\0';
    return (int)len;
}

static void load_ia_cookie_header(char* out, size_t outCap) {
    if (!out || outCap == 0) return;
    out[0] = '\0';
    SceUID fd = sceIoOpen("ux0:data/vitaforge/ia_cookies.txt", SCE_O_RDONLY, 0);
    if (fd < 0) return;
    int n = sceIoRead(fd, out, (SceSize)(outCap - 1));
    sceIoClose(fd);
    if (n <= 0) {
        out[0] = '\0';
        return;
    }
    out[n] = '\0';
    /* Strip trailing CR/LF/spaces */
    while (n > 0 && (out[n - 1] == '\r' || out[n - 1] == '\n' || out[n - 1] == ' ' || out[n - 1] == '\t')) {
        out[--n] = '\0';
    }
}

typedef struct {
    char curUrl[2048];
    char host[256];
    char path[2048];
    char reqBuf[3072];
    char nextUrl[2048];
} OpenScratch;

/* archive.org or a subdomain, not evilarchive.org or archive.org.evil.com. */
static int is_archive_host(const char* host) {
    static const char kDomain[] = "archive.org";
    size_t n = strlen(host), d = sizeof(kDomain) - 1;
    if (n < d || (n > d && host[n - d - 1] != '.')) return 0;
    const char* tail = host + n - d;
    return find_ci(tail, kDomain) == tail;
}

/* Sends one HTTP/1.1 request on an open stream. Safe while an earlier body is still unread
 * (pipelining): the TLS buffer is bidirectional. Returns 1 on success. */
static int http_send_req(DaemonHttpStream* s,
                         const char* host,
                         const char* path,
                         const char* method,
                         const char* rangeHdr,
                         int keepAliveReq,
                         int* outErr) {
    int isIaHost = is_archive_host(host);
    const char* uaStr = isIaHost ? "internetarchive/4.1.0 (VitaForge)" : "VitaForge";
    const char* connStr = keepAliveReq ? "keep-alive" : "close";
    char iaCookie[384];
    iaCookie[0] = '\0';
    if (isIaHost) load_ia_cookie_header(iaCookie, sizeof(iaCookie));

    char reqBuf[2560];
    int reqLen = 0;
    if (rangeHdr && rangeHdr[0]) {
        if (iaCookie[0]) {
            reqLen = sceClibSnprintf(reqBuf, sizeof(reqBuf),
                                     "%s %s HTTP/1.1\r\n"
                                     "Host: %s\r\n"
                                     "User-Agent: %s\r\n"
                                     "Accept: */*\r\n"
                                     "Cookie: %s\r\n"
                                     "Range: %s\r\n"
                                     "Connection: %s\r\n\r\n",
                                     method, path, host, uaStr, iaCookie, rangeHdr, connStr);
        } else {
            reqLen = sceClibSnprintf(reqBuf, sizeof(reqBuf),
                                     "%s %s HTTP/1.1\r\n"
                                     "Host: %s\r\n"
                                     "User-Agent: %s\r\n"
                                     "Accept: */*\r\n"
                                     "Range: %s\r\n"
                                     "Connection: %s\r\n\r\n",
                                     method, path, host, uaStr, rangeHdr, connStr);
        }
    } else {
        if (iaCookie[0]) {
            reqLen = sceClibSnprintf(reqBuf, sizeof(reqBuf),
                                     "%s %s HTTP/1.1\r\n"
                                     "Host: %s\r\n"
                                     "User-Agent: %s\r\n"
                                     "Accept: */*\r\n"
                                     "Cookie: %s\r\n"
                                     "Connection: %s\r\n\r\n",
                                     method, path, host, uaStr, iaCookie, connStr);
        } else {
            reqLen = sceClibSnprintf(reqBuf, sizeof(reqBuf),
                                     "%s %s HTTP/1.1\r\n"
                                     "Host: %s\r\n"
                                     "User-Agent: %s\r\n"
                                     "Accept: */*\r\n"
                                     "Connection: %s\r\n\r\n",
                                     method, path, host, uaStr, connStr);
        }
    }
    if (reqLen <= 0 || reqLen >= (int)sizeof(reqBuf) || !raw_write_all(s, reqBuf, (size_t)reqLen)) {
        if (outErr) *outErr = s->isTls ? -(1000 + br_ssl_engine_last_error(&s->sc.eng)) : -14;
        return 0;
    }
    return 1;
}

/* Parses the next response's headers on the stream.
 * Returns: 1 = final response ready, 2 = 3xx redirect (outNextUrl filled), 0 = error. */
static int http_read_resp(DaemonHttpStream* s,
                          const char* rangeHdr,
                          int keepAliveReq,
                          int* outErr,
                          int* outStatus,
                          uint64_t* outContentLen,
                          uint64_t* outTotalLen,
                          char* outNextUrl,
                          size_t outNextUrlCap) {
    char hdrBuf[4096];
    /* bytes read past the previous body are the start of this response (pipelined short body) */
    size_t hdrLen = s->preLen - s->prePos;
    if (hdrLen >= sizeof(hdrBuf)) {
        if (outErr) *outErr = -19;
        return 0;
    }
    sceClibMemcpy(hdrBuf, s->preBuf + s->prePos, hdrLen);
    hdrBuf[hdrLen] = '\0';
    s->prePos = 0;
    s->preLen = 0;
    s->chunked = 0;
    s->chunkRem = 0;
    s->chunkEof = 0;
    s->keepAlive = 0;
    s->bodyRem = 0;
    if (outNextUrl && outNextUrlCap > 0) outNextUrl[0] = '\0';

    const char* hdrEnd = hdrLen ? strstr(hdrBuf, "\r\n\r\n") : NULL;
    int skipping = 0;
    while (!hdrEnd) {
        if (hdrLen + 1 >= sizeof(hdrBuf)) {
            size_t kept = keep_needed_headers(hdrBuf, hdrLen);
            if (kept == hdrLen) {
                size_t ls = hdrLen;
                while (ls > 0 && hdrBuf[ls - 1] != '\n') --ls;
                if (ls == 0 || is_needed_header(hdrBuf + ls, hdrLen - ls)) break;
                kept = ls;
                skipping = 1;
            }
            hdrLen = kept;
            hdrBuf[hdrLen] = '\0';
        }
        size_t before = hdrLen;
        int r = raw_read(s, hdrBuf + hdrLen, sizeof(hdrBuf) - 1 - hdrLen);
        if (r <= 0) break;
        hdrLen += (size_t)r;
        if (skipping) {
            size_t i = before;
            while (i < hdrLen && hdrBuf[i] != '\n') ++i;
            if (i == hdrLen) { hdrLen = before; continue; }
            memmove(hdrBuf + before, hdrBuf + i + 1, hdrLen - i - 1);
            hdrLen = before + (hdrLen - i - 1);
            skipping = 0;
        }
        hdrBuf[hdrLen] = '\0';
        hdrEnd = strstr(hdrBuf, "\r\n\r\n");
    }
    if (!hdrEnd) {
        if (outErr) *outErr = s->isTls ? -(2000 + br_ssl_engine_last_error(&s->sc.eng)) : -15;
        return 0;
    }

    size_t bodyOff = (size_t)((hdrEnd + 4) - hdrBuf);
    if (bodyOff < hdrLen) {
        size_t rem = hdrLen - bodyOff;
        if (rem > sizeof(s->preBuf)) rem = sizeof(s->preBuf);
        sceClibMemcpy(s->preBuf, hdrBuf + bodyOff, rem);
        s->prePos = 0;
        s->preLen = rem;
    }
    hdrBuf[bodyOff] = '\0';

    int status = 0;
    const char* sp = strchr(hdrBuf, ' ');
    if (sp) status = (int)parse_u64(sp + 1);
    if (outStatus) *outStatus = status;

    if (outNextUrl && outNextUrlCap > 0 &&
        (status == 301 || status == 302 || status == 303 || status == 307 || status == 308)) {
        const char* loc = find_ci(hdrBuf, "\nlocation:");
        if (loc) {
            loc += 10;
            while (*loc == ' ' || *loc == '\t') ++loc;
            size_t w = 0;
            while (*loc && *loc != '\r' && *loc != '\n' && w + 1 < outNextUrlCap) {
                outNextUrl[w++] = *loc++;
            }
            outNextUrl[w] = '\0';
            return 2;
        }
    }

    uint64_t cl = 0, tot = 0;
    const char* clHdr = find_ci(hdrBuf, "\ncontent-length:");
    if (clHdr) cl = parse_u64(clHdr + 16);

    const char* crHdr = find_ci(hdrBuf, "\ncontent-range:");
    if (rangeHdr && rangeHdr[0] && status == 206 && !validate_content_range(rangeHdr, crHdr, &cl, &tot)) {
        if (outErr) *outErr = -20;
        return 0;
    }
    if (crHdr) {
        const char* crEnd = strchr(crHdr + 15, '\n');
        const char* sl = strchr(crHdr + 15, '/');
        if (sl && (!crEnd || sl < crEnd)) {
            tot = parse_u64(sl + 1);
        }
    }
    if (tot == 0 && status == 200 && cl > 0) tot = cl;

    const char* teHdr = find_ci(hdrBuf, "\ntransfer-encoding:");
    if (teHdr && find_ci(teHdr, "chunked") != NULL) {
        s->chunked = 1;
    }

    const char* connHdr = find_ci(hdrBuf, "\nconnection:");
    int srvClose = (connHdr != NULL && find_ci(connHdr, "close") != NULL);
    if (keepAliveReq && !s->chunked && !srvClose && cl > 0) {
        s->keepAlive = 1;
        s->bodyRem = cl;
    }

    if (outContentLen) *outContentLen = cl;
    if (outTotalLen) *outTotalLen = tot;
    return 1;
}

/* One request + its response headers. A fresh request drops any stale read-ahead. */
static int http_roundtrip(DaemonHttpStream* s,
                          const char* host,
                          const char* path,
                          const char* method,
                          const char* rangeHdr,
                          int keepAliveReq,
                          int* outErr,
                          int* outStatus,
                          uint64_t* outContentLen,
                          uint64_t* outTotalLen,
                          char* outNextUrl,
                          size_t outNextUrlCap) {
    s->prePos = 0;
    s->preLen = 0;
    if (!http_send_req(s, host, path, method, rangeHdr, keepAliveReq, outErr)) return 0;
    return http_read_resp(s, rangeHdr, keepAliveReq, outErr, outStatus, outContentLen, outTotalLen,
                          outNextUrl, outNextUrlCap);
}

static DaemonHttpStream* open_ex_internal(const char* url,
                                          const char* method,
                                          const char* rangeHdr,
                                          int keepAliveReq,
                                          int* outErr,
                                          int* outStatus,
                                          uint64_t* outContentLen,
                                          uint64_t* outTotalLen,
                                          char* outFinalUrl,
                                          size_t outFinalUrlCap) {
    if (outErr) *outErr = 0;
    if (outStatus) *outStatus = 0;
    if (outContentLen) *outContentLen = 0;
    if (outTotalLen) *outTotalLen = 0;
    if (outFinalUrl && outFinalUrlCap > 0) outFinalUrl[0] = '\0';
    if (!url || !method) return NULL;

    OpenScratch* sc = (OpenScratch*)malloc(sizeof(OpenScratch));
    if (!sc) {
        if (outErr) *outErr = -12;
        return NULL;
    }
    sceClibSnprintf(sc->curUrl, sizeof(sc->curUrl), "%s", url);

    for (int hop = 0; hop < 8; ++hop) {
        int isTls = 0;
        uint16_t port = 80;
        if (!parse_url(sc->curUrl, &isTls, sc->host, sizeof(sc->host), &port, sc->path, sizeof(sc->path))) {
            if (outErr) *outErr = -10;
            goto fail;
        }

        SceNetInAddr ipAddr;
        sceClibMemset(&ipAddr, 0, sizeof(ipAddr));
        if (!resolve_ipv4(sc->host, &ipAddr)) {
            if (outErr) *outErr = -11;
            goto fail;
        }

        int sock = sceNetSocket("VitaHubUp", SCE_NET_AF_INET, SCE_NET_SOCK_STREAM, 0);
        if (sock < 0) {
            if (outErr) *outErr = sock;
            goto fail;
        }

        int sndTo = 15 * 1000 * 1000;
        int rcvTo = 30 * 1000 * 1000;
        /* Keep-alive parallel workers share SceShell's SceNet pool: 3 x 128K stays below the old 3 x 256K,
         * and two pipelined 128K chunks need ~rate x RTT (~150 KB at 150 ms) of window per socket */
        int rcvBuf = keepAliveReq ? (128 * 1024) : (256 * 1024);
        int sndBuf = keepAliveReq ? (16 * 1024) : (64 * 1024);
        int noDelay = 1;
        sceNetSetsockopt(sock, SCE_NET_SOL_SOCKET, SCE_NET_SO_SNDTIMEO, &sndTo, sizeof(sndTo));
        sceNetSetsockopt(sock, SCE_NET_SOL_SOCKET, SCE_NET_SO_RCVTIMEO, &rcvTo, sizeof(rcvTo));
        sceNetSetsockopt(sock, SCE_NET_SOL_SOCKET, SCE_NET_SO_RCVBUF, &rcvBuf, sizeof(rcvBuf));
        sceNetSetsockopt(sock, SCE_NET_SOL_SOCKET, SCE_NET_SO_SNDBUF, &sndBuf, sizeof(sndBuf));
        sceNetSetsockopt(sock, SCE_NET_IPPROTO_TCP, SCE_NET_TCP_NODELAY, &noDelay, sizeof(noDelay));

        SceNetSockaddrIn sa;
        sceClibMemset(&sa, 0, sizeof(sa));
        sa.sin_len = sizeof(sa);
        sa.sin_family = SCE_NET_AF_INET;
        sa.sin_port = sceNetHtons(port);
        sa.sin_addr = ipAddr;

        if (sceNetConnect(sock, (SceNetSockaddr*)&sa, sizeof(sa)) < 0) {
            if (outErr) *outErr = -12;
            sceNetSocketClose(sock);
            goto fail;
        }

        DaemonHttpStream* s = (DaemonHttpStream*)malloc(sizeof(DaemonHttpStream));
        if (!s) {
            if (outErr) *outErr = -13;
            sceNetSocketClose(sock);
            goto fail;
        }
        sceClibMemset(s, 0, sizeof(*s));
        s->sock = sock;
        s->isTls = isTls;
        s->port = port;
        sceClibSnprintf(s->host, sizeof(s->host), "%s", sc->host);

        if (isTls) {
            br_x509_minimal_context* dummyXc =
                (br_x509_minimal_context*)malloc(sizeof(br_x509_minimal_context));
            if (!dummyXc) {
                if (outErr) *outErr = -18;
                daemon_http_close(s);
                goto fail;
            }
            s->x509.vtable = &kNoVerifyX509Vtable;
            br_ssl_client_init_full(&s->sc, dummyXc, NULL, 0);
            free(dummyXc);
            /* Prefer ChaCha20-Poly1305 first: 4x-6x faster than software AES-GCM on ARMv7 Cortex-A9 */
            static const uint16_t kFastSuites[] = {
                BR_TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256,
                BR_TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256,
                BR_TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256,
                BR_TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256,
                BR_TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384,
                BR_TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384,
                BR_TLS_ECDHE_ECDSA_WITH_AES_128_CBC_SHA256,
                BR_TLS_ECDHE_RSA_WITH_AES_128_CBC_SHA256,
                BR_TLS_ECDHE_ECDSA_WITH_AES_128_CBC_SHA,
                BR_TLS_ECDHE_RSA_WITH_AES_128_CBC_SHA,
                BR_TLS_RSA_WITH_AES_128_GCM_SHA256,
                BR_TLS_RSA_WITH_AES_256_GCM_SHA384,
                BR_TLS_RSA_WITH_AES_128_CBC_SHA256,
                BR_TLS_RSA_WITH_AES_128_CBC_SHA
            };
            br_ssl_engine_set_suites(&s->sc.eng, kFastSuites, sizeof(kFastSuites) / sizeof(kFastSuites[0]));
            /* Table AES (~2x aes_ct on Cortex-A9) for servers that impose AES-GCM (archive.org front):
             * constant time buys nothing here, the files are public and the chain is not verified */
            br_ssl_engine_set_aes_ctr(&s->sc.eng, &br_aes_big_ctr_vtable);
            br_ssl_engine_set_aes_cbc(&s->sc.eng, &br_aes_big_cbcenc_vtable, &br_aes_big_cbcdec_vtable);
            br_ssl_engine_set_x509(&s->sc.eng, &s->x509.vtable);
            br_ssl_engine_set_buffer(&s->sc.eng, s->iobuf, sizeof(s->iobuf), 1);

            static uint64_t sEntropyCtr = 0;
            uint8_t entropy[32];
            uint64_t seed = (uint64_t)sceKernelGetProcessTimeWide() ^
                            ((uint64_t)(uint32_t)sceKernelGetThreadId() << 32) ^
                            ((uint64_t)(uintptr_t)s << 13) ^
                            ((uint64_t)(uintptr_t)entropy << 7) ^
                            (++sEntropyCtr * 0x9E3779B97F4A7C15ULL);
            for (int i = 0; i < 4; ++i) {
                seed += 0x9E3779B97F4A7C15ULL;
                uint64_t z = seed;
                z = (z ^ (z >> 30)) * 0xBF58476D1CE4E5B9ULL;
                z = (z ^ (z >> 27)) * 0x94D049BB133111EBULL;
                z = z ^ (z >> 31);
                for (int b = 0; b < 8; ++b) {
                    entropy[i * 8 + b] = (uint8_t)(z >> (b * 8));
                }
            }
            /* Everything above can be guessed; the system generator is what makes the keys secret. */
            uint8_t rnd[32];
            int rngRc = sceKernelGetRandomNumber(rnd, sizeof(rnd));
            if (rngRc >= 0) {
                for (size_t b = 0; b < sizeof(entropy); ++b) entropy[b] ^= rnd[b];
            } else {
                plat_log("tls: system rng failed", rngRc);
            }
            br_ssl_engine_inject_entropy(&s->sc.eng, entropy, sizeof(entropy));
            br_ssl_client_reset(&s->sc, sc->host, 0);
            br_sslio_init(&s->ioc, &s->sc.eng, sock_read_cb, &s->sock, sock_write_cb, &s->sock);
        }

        int rt = http_roundtrip(s, sc->host, sc->path, method, rangeHdr, keepAliveReq,
                                outErr, outStatus, outContentLen, outTotalLen,
                                sc->nextUrl, sizeof(sc->nextUrl));
        if (rt == 0) {
            daemon_http_close(s);
            goto fail;
        }
        if (rt == 2) {
            daemon_http_close(s);
            if (sc->nextUrl[0] == '/') {
                sceClibSnprintf(sc->curUrl, sizeof(sc->curUrl), "%s://%s%s",
                                isTls ? "https" : "http", sc->host, sc->nextUrl);
            } else if (strncmp(sc->nextUrl, "http://", 7) == 0 || strncmp(sc->nextUrl, "https://", 8) == 0) {
                sceClibSnprintf(sc->curUrl, sizeof(sc->curUrl), "%s", sc->nextUrl);
            } else {
                if (outErr) *outErr = -16;
                goto fail;
            }
            continue;
        }
        if (outFinalUrl && outFinalUrlCap > 0) {
            sceClibSnprintf(outFinalUrl, outFinalUrlCap, "%s", sc->curUrl);
        }
        free(sc);
        return s;
    }

    if (outErr) *outErr = -17;
fail:
    free(sc);
    return NULL;
}

DaemonHttpStream* daemon_http_open_ex(const char* url,
                                      const char* method,
                                      const char* rangeHdr,
                                      int* outErr,
                                      int* outStatus,
                                      uint64_t* outContentLen,
                                      uint64_t* outTotalLen,
                                      char* outFinalUrl,
                                      size_t outFinalUrlCap) {
    return open_ex_internal(url, method, rangeHdr, 0, outErr, outStatus,
                            outContentLen, outTotalLen, outFinalUrl, outFinalUrlCap);
}

/* url's path when it is on the stream's scheme, host and port; NULL otherwise. No allocation. */
static const char* same_origin_path(const DaemonHttpStream* s, const char* url) {
    const char* p = NULL;
    int isTls = 0;
    uint16_t port = 80;
    if (strncmp(url, "https://", 8) == 0) { isTls = 1; port = 443; p = url + 8; }
    else if (strncmp(url, "http://", 7) == 0) { p = url + 7; }
    if (!p) return NULL;
    const char* slash = strchr(p, '/');
    const char* hostEnd = slash ? slash : (p + strlen(p));
    const char* colon = NULL;
    for (const char* q = p; q < hostEnd; ++q) if (*q == ':') colon = q;
    size_t hlen = colon ? (size_t)(colon - p) : (size_t)(hostEnd - p);
    if (colon && colon + 1 < hostEnd) {
        uint64_t pt = parse_u64(colon + 1);
        if (pt > 0 && pt <= 65535) port = (uint16_t)pt;
    }
    if (isTls != s->isTls || port != s->port || hlen != strlen(s->host) || memcmp(p, s->host, hlen) != 0)
        return NULL;
    return slash ? slash : "/";
}

int daemon_http_range_reuse(DaemonHttpStream** sp,
                            const char* url,
                            const char* rangeHdr,
                            int* outErr,
                            int* outStatus,
                            uint64_t* outContentLen) {
    if (outErr) *outErr = 0;
    if (outStatus) *outStatus = 0;
    if (outContentLen) *outContentLen = 0;
    if (!sp || !url || !rangeHdr || !rangeHdr[0]) return 0;

    if (*sp && (*sp)->keepAlive && (*sp)->bodyRem == 0) {
        /* Zero heap allocations on the hot keep-alive reuse path (avoids SceSysmem memblock thrashing) */
        const char* path = same_origin_path(*sp, url);
        if (path) {
            int st = 0, err = 0;
            uint64_t cl = 0, tot = 0;
            int rt = http_roundtrip(*sp, (*sp)->host, path, "GET", rangeHdr, 1,
                                    &err, &st, &cl, &tot, NULL, 0);
            if (rt == 1 && st == 206) {
                if (outStatus) *outStatus = st;
                if (outContentLen) *outContentLen = cl;
                return 1;
            }
        }
        daemon_http_close(*sp);
        *sp = NULL;
    } else if (*sp) {
        daemon_http_close(*sp);
        *sp = NULL;
    }

    uint64_t tot = 0;
    int st = 0;
    *sp = open_ex_internal(url, "GET", rangeHdr, 1, outErr, &st, outContentLen, &tot, NULL, 0);
    if (outStatus) *outStatus = st;
    if (*sp && st == 206) return 1;
    if (*sp) {
        daemon_http_close(*sp);
        *sp = NULL;
    }
    return 0;
}

int daemon_http_pipe_send(DaemonHttpStream* s, const char* url, const char* rangeHdr) {
    if (!s || !s->keepAlive || !url || !rangeHdr || !rangeHdr[0]) return 0;
    const char* path = same_origin_path(s, url);
    int err = 0;
    return path && http_send_req(s, s->host, path, "GET", rangeHdr, 1, &err);
}

int daemon_http_pipe_next(DaemonHttpStream* s, const char* rangeHdr, int* outStatus, uint64_t* outContentLen) {
    if (outStatus) *outStatus = 0;
    if (outContentLen) *outContentLen = 0;
    if (!s || !s->keepAlive || s->bodyRem != 0) return 0;
    int err = 0, st = 0;
    uint64_t cl = 0, tot = 0;
    int rt = http_read_resp(s, rangeHdr, 1, &err, &st, &cl, &tot, NULL, 0);
    if (outStatus) *outStatus = st;
    if (outContentLen) *outContentLen = cl;
    return rt == 1 && st == 206;
}

DaemonHttpStream* daemon_http_open(const char* url,
                                   const char* method,
                                   const char* rangeHdr,
                                   int* outErr,
                                   int* outStatus,
                                   uint64_t* outContentLen,
                                   uint64_t* outTotalLen) {
    return daemon_http_open_ex(url, method, rangeHdr, outErr, outStatus,
                               outContentLen, outTotalLen, NULL, 0);
}

int daemon_http_read(DaemonHttpStream* s, void* buf, size_t len) {
    if (!s || !buf || len == 0) return -1;
    if (!s->chunked) {
        if (s->keepAlive) {
            if (s->bodyRem == 0) return 0;
            if ((uint64_t)len > s->bodyRem) len = (size_t)s->bodyRem;
            int r = raw_read(s, buf, len);
            if (r > 0) s->bodyRem -= (uint64_t)r;
            return r;
        }
        return raw_read(s, buf, len);
    }
    if (s->chunkEof) return 0;

    while (s->chunkRem == 0) {
        char ln[64];
        if (read_line_raw(s, ln, sizeof(ln)) < 0) return -1;
        if (ln[0] == '\0') continue;
        uint64_t csz = 0;
        for (const char* p = ln; *p && *p != ';'; ++p) {
            char c = *p;
            if (c >= '0' && c <= '9') csz = (csz << 4) | (uint64_t)(c - '0');
            else if (c >= 'a' && c <= 'f') csz = (csz << 4) | (uint64_t)(c - 'a' + 10);
            else if (c >= 'A' && c <= 'F') csz = (csz << 4) | (uint64_t)(c - 'A' + 10);
            else break;
        }
        if (csz == 0) {
            s->chunkEof = 1;
            return 0;
        }
        s->chunkRem = csz;
    }

    size_t want = (len < s->chunkRem) ? len : (size_t)s->chunkRem;
    int r = raw_read(s, buf, want);
    if (r > 0) s->chunkRem -= (uint64_t)r;
    return r;
}

int daemon_http_sock(const DaemonHttpStream* s) { return s ? s->sock : -1; }

int daemon_http_keep_alive(const DaemonHttpStream* s) { return s && s->keepAlive; }

void daemon_http_close(DaemonHttpStream* s) {
    if (!s) return;
    if (s->sock >= 0) {
        sceNetSocketClose(s->sock);
        s->sock = -1;
    }
    free(s);
}
