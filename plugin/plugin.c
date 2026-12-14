/* VitaForge background worker, loaded into SceShell on demand by VitaForge
 * (src/install/bg_plugin.rs, taiLoadStartModuleForPid; no config.txt line).
 * The shell never exits, so downloads/extraction keep running over any game.
 * Queue protocol: see jobs.h. */
#include <psp2/kernel/threadmgr.h>
#include <psp2/kernel/cpu.h>
#include <psp2/kernel/modulemgr.h>
#include <psp2/io/fcntl.h>
#include <psp2/io/stat.h>
#include <psp2/rtc.h>
#include "worker.h"
#include <string.h>
#include "plat.h"
#include "notify_vita.h"
#include "proxy_vita.h"

static SceUID kick_evf = -1;
void bg_kick(void) { if (kick_evf >= 0) sceKernelSetEventFlag(kick_evf, 1); }
#ifdef WITH_QM /* Quick Menu row: off by default, it hung the shell at boot once */
#include "qmr/qm_reborn.h"
#endif

#define DIR_ "ux0:data/vitaforge"
#define LOG  DIR_ "/plugin_log.txt"
#define SEP_ID    "vitaforge_bg_sep"
#define PLANE_ID  "vitaforge_bg_plane"
#define LABEL_ID  "vitaforge_bg_label"
#define STATUS_ID "vitaforge_bg_status"

/* no libc in a shell plugin: format "t=<unix> <what> <n>\n" by hand */
static char *put_u(char *p, unsigned long long v)
{
	char tmp[24];
	int i = 0;
	do { tmp[i++] = '0' + v % 10; v /= 10; } while (v);
	while (i) *p++ = tmp[--i];
	return p;
}

static void log_line(const char *what, unsigned n)
{
	char line[64], *p = line;
	SceRtcTick tick;
	sceRtcGetCurrentTick(&tick);
	/* tick = microseconds since 0001-01-01; 62135596800 s to the unix epoch */
	*p++ = 't'; *p++ = '=';
	p = put_u(p, tick.tick / 1000000ULL - 62135596800ULL);
	*p++ = ' ';
	while (*what) *p++ = *what++;
	*p++ = ' ';
	p = put_u(p, n);
	*p++ = '\n';
	SceUID fd = sceIoOpen(LOG, SCE_O_WRONLY | SCE_O_CREAT | SCE_O_APPEND, 0777);
	if (fd >= 0) {
		sceIoWrite(fd, line, p - line);
		sceIoClose(fd);
	}
}

#define QDIR DIR_ "/bg/"

static int worker_thread(SceSize args, void *argp)
{
	sceKernelDelayThread(15 * 1000 * 1000); /* let SceShell finish booting */
	sceIoMkdir("ux0:data", 0777);
	sceIoMkdir(DIR_, 0777);
	sceIoMkdir(DIR_ "/bg", 0777);
	/* logs only ever append: start fresh past 256 KB so they never eat the card */
	SceIoStat st;
	if (sceIoGetstat(LOG, &st) >= 0 && st.st_size > 256 * 1024) sceIoRemove(LOG);
	if (sceIoGetstat(QDIR "worker.log", &st) >= 0 && st.st_size > 256 * 1024) sceIoRemove(QDIR "worker.log");
	log_line("START", 0);
	/* off core 0, where SceShell draws (PSVitaHub's app worker does the same). Verified, not
	 * assumed: SceShell's allowed cores are unknown, so the result and the effective mask are
	 * logged, and a refusal just leaves the default affinity. */
	{
		SceUID self = sceKernelGetThreadId();
		int rc = sceKernelChangeThreadCpuAffinityMask(self, SCE_KERNEL_CPU_MASK_USER_1 | SCE_KERNEL_CPU_MASK_USER_2);
		plat_log("worker affinity set", rc);
		plat_log("worker affinity now", sceKernelGetThreadCpuAffinityMask(self));
	}
	notify_init();
	/* "hook" exists only while the native bar can really deliver; VitaForge checks it */
	sceIoRemove(QDIR "hook");
	kick_evf = sceKernelCreateEventFlag("vitaforge_kick", 0, 0, NULL);
	if (proxy_start(QDIR) >= 0 && hook_start(QDIR)) {
		SceUID fd = sceIoOpen(QDIR "hook", SCE_O_WRONLY | SCE_O_CREAT | SCE_O_TRUNC, 0777);
		if (fd >= 0) sceIoClose(fd);
	}
	/* Event-driven queue: idle, the worker sleeps until VitaForge kicks it (GET /kick on the
	 * proxy after queueing or controlling a job). The 5 min timeout is only a safety net for a
	 * lost kick, so an idle plugin costs one dir listing + heartbeat write per 5 min, not per 5 s.
	 * VitaForge asks the proxy first; the heartbeat fallback is alive for ALIVE_SECS (bg_jobs.rs). */
	for (;;) {
		worker_heartbeat(QDIR);
		if (!worker_tick(QDIR)) {
			SceUInt timeout = 300u * 1000 * 1000;
			if (kick_evf >= 0) sceKernelWaitEventFlag(kick_evf, 1, SCE_EVENT_WAITOR | SCE_EVENT_WAITCLEAR, NULL, &timeout);
			else sceKernelDelayThread(15 * 1000 * 1000);
		}
	}
	return 0;
}

#ifdef WITH_QM
/* Quick Menu row: "VitaForge BG   Active". QuickMenuReborn must load first
 * (listed earlier in config.txt); the weak stubs make this a no-op otherwise. */
static void register_row(void)
{
	QuickMenuRebornSeparator(SEP_ID, SCE_SEPARATOR_HEIGHT);
	QuickMenuRebornRegisterWidget(PLANE_ID, NULL, plane);
	QuickMenuRebornSetWidgetSize(PLANE_ID, SCE_PLANE_WIDTH, 100.0f, 0.0f, 0.0f);
	QuickMenuRebornSetWidgetColor(PLANE_ID, 1.0f, 1.0f, 1.0f, 0.0f);
	QuickMenuRebornRegisterWidget(LABEL_ID, PLANE_ID, text);
	QuickMenuRebornSetWidgetSize(LABEL_ID, 360.0f, 75.0f, 0.0f, 0.0f);
	QuickMenuRebornSetWidgetPosition(LABEL_ID, -200.0f, 0.0f, 0.0f, 0.0f);
	QuickMenuRebornSetWidgetLabel(LABEL_ID, "VitaForge BG");
	QuickMenuRebornRegisterWidget(STATUS_ID, PLANE_ID, text);
	QuickMenuRebornSetWidgetSize(STATUS_ID, 250.0f, 75.0f, 0.0f, 0.0f);
	QuickMenuRebornSetWidgetPosition(STATUS_ID, 250.0f, 0.0f, 0.0f, 0.0f);
	QuickMenuRebornSetWidgetColor(STATUS_ID, 0.10f, 0.65f, 1.0f, 1.0f);
	QuickMenuRebornSetWidgetLabel(STATUS_ID, "Active");
}

#endif

/* same entry alias FTP-for-Vita uses, so the linker finds an entry symbol */
int _start(SceSize args, const void *argp) __attribute__((weak, alias("module_start")));

/* VitaForge loads us into SceShell on demand; a copy still listed in an old config.txt may
 * already be running. Two workers would run the same queue: the second one never starts. */
static int already_loaded(void)
{
	static SceUID ids[256];
	SceSize n = 256;
	if (sceKernelGetModuleList(0xFF, ids, &n) < 0) return 0;
	int copies = 0;
	for (SceSize i = 0; i < n; i++) {
		SceKernelModuleInfo info;
		memset(&info, 0, sizeof(info));
		info.size = sizeof(info);
		if (sceKernelGetModuleInfo(ids[i], &info) >= 0 && !strcmp(info.module_name, "vitaforge_bg")) copies++;
	}
	return copies > 1; /* this one is in the list too */
}

int module_start(SceSize args, const void *argp)
{
	if (already_loaded()) { log_line("ALREADY_LOADED", 0); return SCE_KERNEL_START_FAILED; }
#ifdef WITH_QM
	register_row();
#endif
	SceUID t = sceKernelCreateThread("vitaforge_bg", worker_thread, BG_PRIO, 0x8000, 0, 0, NULL);
	if (t >= 0)
		sceKernelStartThread(t, 0, NULL);
	return SCE_KERNEL_START_SUCCESS;
}

int module_stop(SceSize args, const void *argp)
{
	(void)args; (void)argp;
	/* never unloaded while SceShell lives: the worker thread, the notification callback, the
	 * ExportFile hook and the proxy sockets would all point into freed code */
	return SCE_KERNEL_STOP_CANCEL;
}
