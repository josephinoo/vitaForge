#include <errno.h>
/* Host implementation of plat.h, used by the tests. */
#include "plat.h"
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/statvfs.h>
#include <dirent.h>
#include <time.h>
#include <unistd.h>

/* PLAT_DEEP=<text>: creating a path that contains it fails as a too deep one does on the Vita */
static int refused(const char *p) { const char *e = getenv("PLAT_DEEP"); return e && strstr(p, e); }
int plat_open(const char *p, int m)
{
	if (m != PLAT_R && refused(p)) return PLAT_EINVAL;
	int fl = m == PLAT_R ? O_RDONLY : m == PLAT_W ? O_WRONLY | O_CREAT | O_TRUNC
	       : m == PLAT_WX ? O_WRONLY | O_CREAT | O_EXCL : O_WRONLY | O_CREAT | O_APPEND;
	int fd = open(p, fl, 0644);
	return fd < 0 && errno == EEXIST ? PLAT_EEXIST : fd;
}
unsigned long plat_posix_reads; /* tests count card requests with it */
int plat_read(int fd, void *b, uint32_t n) { plat_posix_reads++; return (int)read(fd, b, n); }
/* PLAT_WRITE_FAIL_AFTER=<bytes>: writes fail once that many bytes went out (a card filling up) */
/* PLAT_STANDBY_AFTER=<bytes>: once that many were written, every open file dies, as after standby on the Vita */
int plat_write(int fd, const void *b, uint32_t n)
{
	static long long standby = -2;
	if (standby == -2) { const char *e = getenv("PLAT_STANDBY_AFTER"); standby = e ? atoll(e) : -1; }
	if (standby >= 0 && (standby -= n) < 0) {
		standby = -1;
		for (int f = 3; f < 64; f++) close(f);
	}
	static long long left = -2;
	if (left == -2) { const char *e = getenv("PLAT_WRITE_FAIL_AFTER"); left = e ? atoll(e) : -1; }
	if (left >= 0) {
		if ((long long)n > left) return -1;
		left -= n;
	}
	return (int)write(fd, b, n);
}
int64_t plat_seek(int fd, int64_t o, int w) { return lseek(fd, o, w); }
void plat_close(int fd) { close(fd); }
int plat_rename(const char *a, const char *b) { return rename(a, b); }
int plat_remove(const char *p) { return unlink(p); }
int plat_exists(const char *p) { struct stat s; return stat(p, &s) == 0; }
int64_t plat_file_size(const char *p) { struct stat s; return stat(p, &s) ? -1 : (int64_t)s.st_size; }
int64_t plat_free_space(const char *p)
{
	const char *fake = getenv("PLAT_FREE"); /* tests simulate a nearly full card */
	if (fake) return atoll(fake);
	struct statvfs v;
	return statvfs(p, &v) ? -1 : (int64_t)v.f_bavail * (int64_t)v.f_frsize;
}
int plat_mkdir_p(const char *path)
{
	char t[PLAT_PATH_MAX];
	size_t n = strlen(path);
	if (n >= sizeof(t)) return -1;
	memcpy(t, path, n + 1);
	for (size_t i = 1; i <= n; i++)
		if (t[i] == '/' || t[i] == 0) {
			char c = t[i];
			t[i] = 0;
			if (mkdir(t, 0755) && !plat_exists(t)) return -1;
			t[i] = c;
		}
	return 0;
}
/* PLAT_MEM_LIMIT=<bytes>: caps live plat_alloc bytes (simulates tight SceShell memory) */
static size_t mem_used;
void *plat_alloc(size_t n)
{
	static long long lim = -2;
	if (lim == -2) { const char *e = getenv("PLAT_MEM_LIMIT"); lim = e ? atoll(e) : -1; }
	if (lim >= 0 && mem_used + n > (size_t)lim) return NULL;
	size_t *p = (size_t *)malloc(n + 16);
	if (!p) return NULL;
	p[0] = n;
	mem_used += n;
	return (char *)p + 16;
}
void plat_free(void *p)
{
	if (!p) return;
	size_t *hdr = (size_t *)((char *)p - 16);
	mem_used -= hdr[0];
	free(hdr);
}
uint64_t plat_now(void) { return (uint64_t)time(NULL); }
void plat_sleep_ms(uint32_t ms) { if (!getenv("PLAT_FAST")) usleep(ms * 1000); } /* tests skip backoff waits */
int plat_list(const char *dir, void (*cb)(const char *, void *), void *u)
{
	DIR *d = opendir(dir);
	if (!d) return -1;
	struct dirent *e;
	while ((e = readdir(d)))
		if (strcmp(e->d_name, ".") && strcmp(e->d_name, "..")) cb(e->d_name, u);
	closedir(d);
	return 0;
}
void plat_log(const char *tag, int64_t v) { (void)tag; (void)v; }
void plat_log_hold(int on) { (void)on; }

uint64_t plat_us(void)
{
	struct timespec ts;
	clock_gettime(CLOCK_MONOTONIC, &ts);
	return (uint64_t)ts.tv_sec * 1000000u + (uint64_t)ts.tv_nsec / 1000u;
}

/* host: no scheduler, just remember what the worker asked for (tests check it is restored) */
int plat_prio_now = 0, plat_prio_drops = 0;
int plat_thread_prio(int prio)
{
	int old = plat_prio_now;
	if (prio != old && prio == PLAT_PRIO_EXTRACT) plat_prio_drops++;
	plat_prio_now = prio;
	return old;
}

void plat_keep_awake(void) {}

/* host: no SceIo queue and no shell to starve */
int plat_io_prio_low(void) { return -1; }
void plat_io_prio_restore(int old) { (void)old; }
volatile uint32_t plat_probe_late_max_us, plat_probe_stat_max_us;
void plat_probe_start(void) {}
void plat_probe_stop(void) {}
/* host: nobody holds a pad, always idle */
uint32_t plat_user_idle_ms(void) { return 0xFFFFFFFFu; }
