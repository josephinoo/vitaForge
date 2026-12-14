/* Vita implementation of plat.h (runs inside SceShell, no libc). */
#include <psp2/kernel/processmgr.h>
#include "plat.h"
#include <psp2/appmgr.h>
#include <psp2/ctrl.h>
#include <psp2/io/dirent.h>
#include <psp2/io/fcntl.h>
#include <psp2/io/stat.h>
#include <psp2/kernel/sysmem.h>
#include <psp2/kernel/threadmgr.h>
#include <psp2/rtc.h>
#include <string.h>

int64_t plat_file_size(const char *p);

int plat_open(const char *p, int m)
{
	int fl = m == PLAT_R ? SCE_O_RDONLY : m == PLAT_W ? SCE_O_WRONLY | SCE_O_CREAT | SCE_O_TRUNC
	       : m == PLAT_WX ? SCE_O_WRONLY | SCE_O_CREAT | SCE_O_EXCL : SCE_O_WRONLY | SCE_O_CREAT | SCE_O_APPEND;
	int fd = sceIoOpen(p, fl, 0777);
	return (unsigned)fd == 0x80010011u ? PLAT_EEXIST : fd;
}
int plat_read(int fd, void *b, uint32_t n) { return sceIoRead(fd, b, n); }
int plat_write(int fd, const void *b, uint32_t n) { return sceIoWrite(fd, b, n); }
int64_t plat_seek(int fd, int64_t o, int w) { return sceIoLseek(fd, o, w); }
void plat_close(int fd) { sceIoClose(fd); }
int plat_rename(const char *a, const char *b)
{
	if (sceIoRename(a, b) >= 0) return 0;
	/* sceIoRename refuses to replace an existing file on ux0: drop it and retry */
	if (plat_file_size(b) >= 0) {
		sceIoRemove(b);
		if (sceIoRename(a, b) >= 0) return 0;
	}
	return -1;
}
int plat_remove(const char *p) { return sceIoRemove(p) < 0 ? -1 : 0; }

int64_t plat_file_size(const char *p)
{
	SceIoStat st;
	return sceIoGetstat(p, &st) < 0 ? -1 : (int64_t)st.st_size;
}
int plat_exists(const char *p)
{
	if (plat_file_size(p) >= 0) return 1;
	SceUID d = sceIoDopen(p);
	if (d < 0) return 0;
	sceIoDclose(d);
	return 1;
}

int plat_mkdir_p(const char *path)
{
	char t[PLAT_PATH_MAX];
	size_t n = strlen(path);
	if (n >= sizeof(t)) return -1;
	/* the parent usually exists: one mkdir instead of a Dopen per level. "exists" is the same
	 * 0x80010011 as plat_open's; any other refusal falls back to the walk below */
	int r = sceIoMkdir(path, 0777);
	if (r >= 0 || (unsigned)r == 0x80010011u) return 0;
	memcpy(t, path, n + 1);
	for (size_t i = 1; i <= n; i++)
		if (t[i] == '/' || t[i] == 0) {
			char c = t[i];
			t[i] = 0;
			if (t[i - 1] != ':') { /* skip the "ux0:" device prefix */
				SceUID d = sceIoDopen(t);
				if (d >= 0) sceIoDclose(d);
				else if (sceIoMkdir(t, 0777) < 0) return -1;
			}
			t[i] = c;
		}
	return 0;
}

int plat_is_dir(const char *p)
{
	SceIoStat st;
	return sceIoGetstat(p, &st) >= 0 && SCE_S_ISDIR(st.st_mode);
}
int plat_rmdir(const char *p) { return sceIoRmdir(p) < 0 ? -1 : 0; }
void plat_sync(const char *path)
{
	char dev[16];
	size_t i = 0;
	while (path[i] && path[i] != ':' && i < 10) i++;
	if (path[i] != ':') return;
	memcpy(dev, path, i + 1);
	dev[i + 1] = 0;
	sceIoSync(dev, 0);
}
int plat_app_running(const char *title_id)
{
	SceUID pid = -1;
	int r = sceAppMgrGetIdByName(&pid, title_id);
	if (r >= 0) return 1;
	return (unsigned)r == 0x80802012u ? 0 : -1; /* AppMgr: no such running app */
}
int64_t plat_free_space(const char *path)
{
	char dev[16];
	size_t i = 0;
	while (path[i] && path[i] != ':' && i < 10) i++;
	if (path[i] != ':') return -1;
	memcpy(dev, path, i + 1);
	dev[i + 1] = 0;
	uint64_t max = 0, free_b = 0;
	return sceAppMgrGetDevInfo(dev, &max, &free_b) < 0 ? -1 : (int64_t)free_b;
}

uint64_t plat_us(void)
{
	SceRtcTick t;
	sceRtcGetCurrentTick(&t); /* ticks are microseconds */
	return t.tick;
}
uint64_t plat_now(void)
{
	SceRtcTick t;
	sceRtcGetCurrentTick(&t);
	return t.tick / 1000000ULL - 62135596800ULL; /* 0001-01-01 -> unix epoch */
}
void plat_sleep_ms(uint32_t ms) { sceKernelDelayThread(ms * 1000); }

int plat_list(const char *dir, void (*cb)(const char *, void *), void *u)
{
	SceUID d = sceIoDopen(dir);
	if (d < 0) return -1;
	SceIoDirent e;
	memset(&e, 0, sizeof(e));
	while (sceIoDread(d, &e) > 0) {
		if (e.d_name[0] && strcmp(e.d_name, ".") && strcmp(e.d_name, "..")) cb(e.d_name, u);
		memset(&e, 0, sizeof(e));
	}
	sceIoDclose(d);
	return 0;
}

/* Page-aligned dynamic allocator via SceSysmem so .bss stays tiny at SceShell boot. */
typedef struct {
	SceUID uid;
	uint32_t magic;
	uint32_t pad[2];
} vf_mem_hdr_t;

#define VF_MEM_MAGIC 0x56464D42u

void *plat_alloc(size_t n)
{
	if (n == 0) n = 16;
	size_t aligned = (sizeof(vf_mem_hdr_t) + n + 0xFFFu) & ~(size_t)0xFFFu;
	SceUID uid = sceKernelAllocMemBlock("vf_bg_mem", SCE_KERNEL_MEMBLOCK_TYPE_USER_RW, aligned, NULL);
	if (uid < 0) return NULL;
	void *base = NULL;
	if (sceKernelGetMemBlockBase(uid, &base) < 0 || !base) {
		sceKernelFreeMemBlock(uid);
		return NULL;
	}
	vf_mem_hdr_t *hdr = (vf_mem_hdr_t *)base;
	hdr->uid = uid;
	hdr->magic = VF_MEM_MAGIC;
	hdr->pad[0] = 0;
	hdr->pad[1] = 0;
	return (void *)(hdr + 1);
}

void plat_free(void *p)
{
	if (!p) return;
	vf_mem_hdr_t *hdr = ((vf_mem_hdr_t *)p) - 1;
	if (hdr->magic == VF_MEM_MAGIC) {
		SceUID uid = hdr->uid;
		hdr->magic = 0;
		sceKernelFreeMemBlock(uid);
	}
}

static void log_write(const char *s, uint32_t n)
{
	int fd = sceIoOpen("ux0:data/vitaforge/bg/worker.log", SCE_O_WRONLY | SCE_O_CREAT | SCE_O_APPEND, 0777);
	if (fd >= 0) { sceIoWrite(fd, s, n); sceIoClose(fd); }
}

/* plat_log_hold: a perf window's ~20 lines in one open/write/close instead of 20 */
static SceUID log_hold_tid = -1;
static char log_buf[2048];
static uint32_t log_held;
static void log_flush(void)
{
	if (log_held) log_write(log_buf, log_held);
	log_held = 0;
}

void plat_log(const char *tag, int64_t v)
{
	static const char hx[] = "0123456789abcdef";
	char line[96], *p = line;
	uint64_t t = plat_now();
	char d[24]; int i = 24; d[--i] = 0;
	do { d[--i] = (char)('0' + t % 10); t /= 10; } while (t);
	*p++ = 't'; *p++ = '=';
	while (d[i]) *p++ = d[i++];
	*p++ = ' ';
	for (int k = 0; tag[k] && k < 40; k++) *p++ = tag[k];
	*p++ = ' '; *p++ = '0'; *p++ = 'x';
	for (int s = 28; s >= 0; s -= 4) *p++ = hx[((uint32_t)v >> s) & 15];
	*p++ = '\n';
	uint32_t n = (uint32_t)(p - line);
	/* held by this thread: batch the line (proxy threads log too, they always write straight) */
	if (log_hold_tid >= 0 && sceKernelGetThreadId() == log_hold_tid) {
		if (log_held + n > sizeof(log_buf)) log_flush();
		memcpy(log_buf + log_held, line, n);
		log_held += n;
		return;
	}
	log_write(line, n);
}

void plat_log_hold(int on)
{
	if (on) { log_hold_tid = sceKernelGetThreadId(); return; }
	log_flush();
	log_hold_tid = -1;
}

int plat_thread_prio(int prio)
{
	int old = sceKernelGetThreadCurrentPriority();
	int rc = sceKernelChangeThreadPriority(SCE_KERNEL_THREAD_ID_SELF, prio);
	if (rc < 0) plat_log("thread prio refused", rc); /* stays where it was: only slower or faster */
	return old;
}

void plat_keep_awake(void) { sceKernelPowerTick(SCE_KERNEL_POWER_TICK_DISABLE_AUTO_SUSPEND); }

/* sceIo{Get,Set}ThreadDefaultPriority are in VitaSDK without documented values. Assumed: like
 * thread priorities, a bigger number is lower. Take the biggest value the kernel accepts above
 * the current one; every refusal is harmless, the result is logged. */
int plat_io_prio_low(void)
{
	int old = sceIoGetThreadDefaultPriority();
	plat_log("io prio was", old);
	if (old < 0) return -1;
	for (int p = 255; p > old; p--)
		if (sceIoSetThreadDefaultPriority(p) >= 0) { plat_log("io prio now", p); return old; }
	plat_log("io prio refused", old);
	return -1;
}
void plat_io_prio_restore(int old)
{
	if (old >= 0) sceIoSetThreadDefaultPriority(old);
}

volatile uint32_t plat_probe_late_max_us, plat_probe_stat_max_us;
static volatile int probe_run;
static SceUID probe_tid = -1;
#define PROBE_US 50000
static int probe_thread(SceSize a, void *p)
{
	(void)a; (void)p;
	uint64_t next_stat = plat_us();
	while (probe_run) {
		uint64_t t0 = plat_us();
		/* 50 ms, not 10: at 0x60 (SceShell's UI priority) a 100 Hz probe was itself a cost */
		sceKernelDelayThread(PROBE_US);
		uint64_t t1 = plat_us(), late = t1 - t0 > PROBE_US ? t1 - t0 - PROBE_US : 0;
		if (late > plat_probe_late_max_us) plat_probe_late_max_us = (uint32_t)late;
		if (t1 >= next_stat) {
			SceIoStat st;
			sceIoGetstat("ux0:data/vitaforge/bg", &st);
			uint64_t d = plat_us() - t1;
			if (d > plat_probe_stat_max_us) plat_probe_stat_max_us = (uint32_t)d;
			next_stat = t1 + 1000000;
		}
	}
	return 0;
}
void plat_probe_start(void)
{
	plat_probe_late_max_us = plat_probe_stat_max_us = 0;
	probe_run = 1;
	/* 0x60: around SceShell's UI threads, so its lateness is what the shell sees */
	probe_tid = sceKernelCreateThread("vitaforge_probe", probe_thread, 0x60, 0x1000, 0, 0, NULL);
	if (probe_tid < 0 || sceKernelStartThread(probe_tid, 0, NULL) < 0) {
		plat_log("probe start failed", probe_tid);
		if (probe_tid >= 0) sceKernelDeleteThread(probe_tid);
		probe_tid = -1;
		probe_run = 0;
	}
}
void plat_probe_stop(void)
{
	probe_run = 0;
	if (probe_tid >= 0) { sceKernelWaitThreadEnd(probe_tid, NULL, NULL); sceKernelDeleteThread(probe_tid); probe_tid = -1; }
}

/* ms since the pad last changed (buttons or a stick off-centre move). On a peek error the
 * user counts as active: the extraction then paces as conservatively as before. */
uint32_t plat_user_idle_ms(void)
{
	static uint32_t last_buttons;
	static uint8_t last_lx = 128, last_ly = 128, last_rx = 128, last_ry = 128;
	static uint64_t last_change;
	uint64_t now = plat_us();
	if (!last_change) last_change = now;
	SceCtrlData pad;
	memset(&pad, 0, sizeof(pad));
	if (sceCtrlPeekBufferPositive(0, &pad, 1) < 0) return 0;
#define MOVED(a, b) ((a) > (b) ? (a) - (b) > 24 : (b) - (a) > 24)
	if (pad.buttons != last_buttons || MOVED(pad.lx, last_lx) || MOVED(pad.ly, last_ly)
	    || MOVED(pad.rx, last_rx) || MOVED(pad.ry, last_ry)) {
		last_change = now;
		last_buttons = pad.buttons;
		last_lx = pad.lx; last_ly = pad.ly; last_rx = pad.rx; last_ry = pad.ry;
	}
#undef MOVED
	uint64_t ms = (now - last_change) / 1000u;
	return ms > 0xFFFFFFFFu ? 0xFFFFFFFFu : (uint32_t)ms;
}
