#ifndef ZIPX_H
#define ZIPX_H
#include <stdint.h>

enum {
	ZIPX_OK = 0,
	ZIPX_E_IO = -1,       /* open/read/write failed */
	ZIPX_E_FORMAT = -2,   /* not a zip / truncated / unsupported method */
	ZIPX_E_PATH = -3,     /* ZIP Slip or otherwise unsafe entry name */
	ZIPX_E_SPACE = -4,    /* not enough free space */
	ZIPX_E_CRC = -5,      /* entry data doesn't match its CRC32 */
	ZIPX_E_CANCEL = -6    /* progress callback asked to stop */
};

/* Called after every chunk; return non-zero to cancel. */
/* overwrite = ZIPX_DIRECT: write each file under its final name, no .vfpart + rename. Only for a
 * job that re-extracts everything when retried: a cut file is left truncated, not the old one. */
enum { ZIPX_DIRECT = 2 };

typedef int (*zipx_progress)(uint64_t done, uint64_t total, void *user);

/* Extracts `zip_path` under `dest_dir` (created if missing).
 * Names are validated for the whole archive and free space checked BEFORE any
 * byte is written. Each file goes to "<name>.vfpart" and is renamed into place
 * when its CRC matches, so an interrupt never leaves a half-written real file.
 * Existing files are kept unless `overwrite`. Re-running after an interrupt
 * is safe. */
int zipx_extract(const char *zip_path, const char *dest_dir, int overwrite,
                 zipx_progress cb, void *user);

/* Calls cb with each distinct first path component ("recvx" for "recvx/a/b.bin"), up to 64. 0 ok. */
int zipx_top_names(const char *zip_path, void (*cb)(const char *name, void *u), void *u);

/* 1 if the entry name is safe to join under a destination directory. */
/* perf counters for the worker log: files written, and us in open+close+rename */
extern uint32_t zipx_files;
/* set by the caller between callbacks: 1 = user idle, use 256 KiB card I/O slices */
extern int zipx_big;
extern uint64_t zipx_meta_us, zipx_inflate_us, zipx_io_us;
extern uint64_t zipx_meta_max_us, zipx_inflate_max_us, zipx_io_max_us;

int zipx_name_ok(const char *name, uint32_t len);
#endif
