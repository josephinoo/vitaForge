#pragma once

#include <stddef.h>
#include <stdint.h>

typedef struct DaemonHttpStream DaemonHttpStream;

/*
 * Pure-C BearSSL TLS 1.2 (ECDSA + RSA + ChaCha20 + AES-GCM + SNI) + HTTP/1.1 client.
 * Zero SceHttp / SceSsl / SceLibc dependency — works natively inside SceShell (*main)
 * against archive.org, GitHub, Cloudflare, AWS S3, and plain HTTP servers.
 */
DaemonHttpStream* daemon_http_open_ex(const char* url,
                                      const char* method,
                                      const char* rangeHdr,
                                      int* outErr,
                                      int* outStatus,
                                      uint64_t* outContentLen,
                                      uint64_t* outTotalLen,
                                      char* outFinalUrl,
                                      size_t outFinalUrlCap);

DaemonHttpStream* daemon_http_open(const char* url,
                                   const char* method,
                                   const char* rangeHdr,
                                   int* outErr,
                                   int* outStatus,
                                   uint64_t* outContentLen,
                                   uint64_t* outTotalLen);

int daemon_http_read(DaemonHttpStream* s, void* buf, size_t len);
void daemon_http_close(DaemonHttpStream* s);
/* the stream's socket, for sceNetSocketAbort from another thread; -1 if none */
int daemon_http_sock(const DaemonHttpStream* s);
/* 1 when the current response leaves the connection open for another request */
int daemon_http_keep_alive(const DaemonHttpStream* s);

/* Persistent-TLS (Connection: keep-alive) 206 Range GET on a pre-resolved URL.
 * Reuses *sp when idle on the same host:port, transparently reconnecting once if closed.
 * Returns 1 on HTTP 206 (with validated Content-Range), 0 on error (closes *sp on failure). */
int daemon_http_range_reuse(DaemonHttpStream** sp,
                            const char* url,
                            const char* rangeHdr,
                            int* outErr,
                            int* outStatus,
                            uint64_t* outContentLen);

/* HTTP/1.1 pipelining on a keep-alive stream from daemon_http_range_reuse:
 * pipe_send queues the next Range GET (same host) while the current body is still being read;
 * once that body is fully read, pipe_next parses the queued response.
 * Both return 1 on success (pipe_next: HTTP 206 with validated Content-Range), 0 on error. */
int daemon_http_pipe_send(DaemonHttpStream* s, const char* url, const char* rangeHdr);
int daemon_http_pipe_next(DaemonHttpStream* s, const char* rangeHdr, int* outStatus, uint64_t* outContentLen);
