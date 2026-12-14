#ifndef JOBS_H
#define JOBS_H
#include <stdint.h>

/* Job + state files live in a queue dir, one pair per job:
 *   <id>.job    written by VitaForge (immutable once queued)
 *   <id>.state  written by the plugin
 *   <id>.ctl    "pause" | "resume" | "cancel", written by VitaForge, consumed by the plugin
 * Format: one "key=value" per line. Writes are tmp + rename (atomic). */

enum job_status { JS_QUEUED, JS_DOWNLOADING, JS_PAUSED, JS_VERIFYING, JS_EXTRACTING, JS_COMPLETED, JS_FAILED, JS_CANCELLED,
	/* data extracted into its stage folder, being moved into place: resumes the move, never re-extracts */
	JS_COMMITTING };

typedef struct {
	char url[1024], dest[512], extract_to[512], name[128], md5[33];
	char kind[12];           /* "data": zip saved at dest, extracted into extract_to, then deleted;
                                "vpk": installed; "vpk_only": file kept at dest (ROMs) */
	uint64_t size;           /* 0 = unknown */
	int overwrite;
	int bgdl;                /* downloaded by the native bar; the hook delivers `dest` */
	uint64_t created;
	char title_id[16];        /* the game's, for the notification icon; may be empty */
} job_t;

typedef struct {
	int status;              /* enum job_status */
	uint64_t downloaded, total, extract_done, extract_total, updated;
	char error[160];
} state_t;

const char *job_status_name(int s);
int job_read(const char *path, job_t *j);                 /* 0 ok, <0 error */
int job_write(const char *path, const job_t *j);
int state_read(const char *path, state_t *s);
int state_write(const char *path, const state_t *s);
/* Whose bubble the progress notification shows: the game's once it is installed
 * (installed = ux0:app/<title_id> exists), else VitaForge's. */
const char *jobs_pick_owner(const char *title_id, int installed);

/* " · 45 s" / " · 12 min" / " · 2 h" (rounded up) for a notification; "" when secs is 0 */
void jobs_fmt_eta(char *out, int cap, uint64_t secs);

/* Tiny helpers shared with the tests */
int kv_get(const char *text, const char *key, char *out, int cap); /* 1 found */
#endif
