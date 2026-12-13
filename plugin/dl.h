#ifndef DL_H
#define DL_H
#include <stdint.h>

enum { DL_OK = 0, DL_E_NET = -1 /* retryable */, DL_E_HTTP = -2 /* fatal: 404, 403... */, DL_E_CANCEL = -3, DL_E_IO = -4 };

/* Progress hook: bytes now on disk and total (0 if unknown); non-zero cancels. */
typedef int (*dl_progress)(uint64_t have, uint64_t total, void *user);

/* Downloads `url` by APPENDING to `part_path` (ux0 can't grow files with seek),
 * resuming from the file's current size with a Range request. If the server
 * ignores Range and sends the whole file, the part file is truncated first.
 * Returns DL_OK when the file is complete. Implemented by dl_vita.c (sceHttp)
 * and dl_host.c (local files, for tests). */
/* Set by the worker: sees every block dl_get appends, at its file offset (streaming md5). */
extern void (*dl_on_data)(const void *data, uint32_t n, uint64_t offset);

int dl_get(const char *url, const char *part_path, dl_progress cb, void *user, int *http_status);
/* Loads the net/http stack; 0 ok. */
int dl_init(void);
/* GETs `url` (bytes start..end when `ranged`) and hands each chunk to `sink`
 * (non-zero aborts). `buf` is the caller's, so streams can run in parallel. Vita only. */
int dl_stream(const char *url, int ranged, uint64_t start, uint64_t end, unsigned char *buf, uint32_t cap,
              int (*sink)(const void *data, int n, void *user), void *user);
/* archive.org only: 4 parallel 128 KB Range blocks forwarded in order (PSVitaHub's accelerator).
 * DL_E_NET with *sent < length means: resume with dl_stream from start + *sent. */
int dl_stream_ia(const char *url, uint64_t start, uint64_t end,
                 int (*sink)(const void *data, int n, void *user), void *user, uint64_t *sent);
#endif
