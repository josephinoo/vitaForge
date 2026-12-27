/* Portable half of the native-download-bar bridge (host tested). The Vita half is
 * proxy_vita.c (loopback proxy) and hook_vita.c (SceShell ExportFile hook). */
#ifndef BGPROXY_H
#define BGPROXY_H
#include <stdint.h>

typedef struct {
	int head;                /* HEAD instead of GET */
	int has_range, has_end;
	uint64_t start, end;     /* inclusive, as in the Range header */
	char id[64];             /* from /dl/<id>.<ext> */
} preq_t;

/* 0 ok, <0 not a request we serve. `req` is the NUL-terminated header block. */
int proxy_parse(const char *req, preq_t *r);
/* Writes the response header for a `size` byte file; its length, or <0 if the range is unsatisfiable. */
int proxy_reply(const preq_t *r, uint64_t size, char *out, int cap);
/* bgdl=2 jobs: the plugin downloads the real file itself; SceDownload only gets a
 * MIRROR_SIZE file paced to the job's progress so LiveArea shows a bar without its
 * ~166 KB/s ingest cap (measured 2026-12-04). The last MIRROR_RESERVE bytes are kept
 * for keep-alive trickle while the real download stalls, and sent on completion. */
#define BG_MIRROR 2
/* A data card that waited queued behind its VPK failed with 0x80103a1a within a minute
 * on 1 byte / 5 s (2026-12-05): trickle MIRROR_TRICKLE bytes every second instead,
 * from a reserve that lasts ~4.5 h of stall. */
#define MIRROR_SIZE (1024u * 1024u)
#define MIRROR_RESERVE (512u * 1024u)
#define MIRROR_TRICKLE 32u
/* Bytes of the mirror file the state text allows: 1 complete, 0 in progress, -1 failed. */
int bg_mirror_target(const char *state, uint64_t *target);
/* Reads <qdir><id>.job if it is a native-bar job (0) or a mirror job (BG_MIRROR). `buf` is caller-owned scratch
 * (job_read's buffer belongs to the worker thread). 0 ok. */
int bg_peek(const char *qdir, const char *id, char *buf, int cap,
            char *url, int url_cap, char *dest, int dest_cap, uint64_t *size);
/* A finished native download sits in `dir` as <id>.<ext>: move it to the job's
 * dest so the worker picks it up. 1 if claimed (ours), 0 otherwise. */
int bg_claim(const char *qdir, const char *dir, char *id_out, int id_cap);
/* Whether the 3 halfwords at a hook target are safe to hook: a function start, or a taiHEN hook already there. */
int hook_target_ok(const uint16_t *op);
#endif
