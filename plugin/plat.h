/* Platform shim: the core (jobs/zipx/md5) only talks to the OS through this,
 * so it builds on the host (plat_posix.c, for tests) and on the Vita (plat_vita.c). */
#ifndef PLAT_H
#define PLAT_H
#include <stdint.h>
#include <stddef.h>

/* longest path zipx builds; plat_mkdir_p must accept it */
#define PLAT_PATH_MAX 1552

enum { PLAT_R = 0, PLAT_W = 1, PLAT_A = 2, PLAT_WX = 3 }; /* read / create+truncate / append / create-only */
#define PLAT_EEXIST (-2) /* plat_open(PLAT_WX) on a file that exists */

int      plat_open(const char *path, int mode);          /* fd >= 0 or < 0 */
int      plat_read(int fd, void *buf, uint32_t n);       /* bytes read or < 0 */
int      plat_write(int fd, const void *buf, uint32_t n);
int64_t  plat_seek(int fd, int64_t off, int whence);     /* whence: 0 set, 1 cur, 2 end */
void     plat_close(int fd);
int      plat_rename(const char *from, const char *to);
int      plat_remove(const char *path);
int      plat_exists(const char *path);
int      plat_mkdir_p(const char *path);                 /* 0 ok */
int64_t  plat_file_size(const char *path);               /* < 0 if missing */
int64_t  plat_free_space(const char *path);              /* bytes, < 0 unknown */
int      plat_is_dir(const char *path);                  /* 1 folder, 0 not / missing */
int      plat_rmdir(const char *path);                   /* 0 ok, empty folders only */
void     plat_sync(const char *path);                    /* flush the path's device to the card */
int      plat_app_running(const char *title_id);         /* 1 running, 0 not, <0 unknown */
uint64_t plat_us(void);                                  /* monotonic-enough microseconds, for perf logs */
uint64_t plat_now(void);                                 /* unix seconds */
void     plat_sleep_ms(uint32_t ms);
/* Sets the calling thread's priority, returns the previous one. Extraction runs at
 * PLAT_PRIO_EXTRACT so SceShell's UI wins the CPU; downloads keep BG_PRIO (SceDownload starves). */
#define  PLAT_PRIO_EXTRACT 0xBF /* lowest user priority, as playstation-shell-companion */
int      plat_thread_prio(int prio);
/* Lowers the calling thread's SceIo priority (card queue, which thread priority doesn't reach);
 * returns the old one, or -1 if none was taken. plat_io_prio_restore(old) puts it back. */
int      plat_io_prio_low(void);
void     plat_io_prio_restore(int old);
/* Responsiveness probe while extracting: a shell-priority thread records how late its 10 ms
 * sleeps wake (CPU starvation) and how long a once-a-second stat takes (card contention). */
extern volatile uint32_t plat_probe_late_max_us, plat_probe_stat_max_us;
void     plat_probe_start(void);
void     plat_probe_stop(void);
/* ms since the user last touched the pad (host: always idle) */
uint32_t plat_user_idle_ms(void);
/* calls cb(name) for each directory entry (no "." / ".."); 0 ok */
int      plat_list(const char *dir, void (*cb)(const char *name, void *u), void *u);
/* diagnostic breadcrumb (Vita: appends to bg/worker.log; host: no-op) */
void     plat_log(const char *tag, int64_t value);
/* 1: this thread's plat_log lines are batched; 0: written in one go (host: no-op) */
void     plat_log_hold(int on);
/* Worker priority (unzip/MD5/install: heavy CPU): below SceShell's UI threads (lower number = higher
 * priority, user range 64..191) so they never freeze the shell. */
#define BG_PRIO 0xA0
/* Proxy priority: normal. It only relays network bytes, and starving it (VitaForge or a game in front)
 * stalls SceDownload until it fails with 0x80103a1a; seen at 2 MB of 200 MB with BG_PRIO. */
#define PROXY_PRIO 0x10000100
/* SceShell has no libc printf: sceClib's on the Vita */
#ifdef __vita__
#include <psp2/kernel/clib.h>
#define plat_snprintf sceClibSnprintf
#else
#include <stdio.h>
#define plat_snprintf snprintf
#endif
void    *plat_alloc(size_t n);
void     plat_free(void *p);
/* keeps the console from auto-suspending (screen-off idle timer) while a job runs */
void plat_keep_awake(void);

#endif
