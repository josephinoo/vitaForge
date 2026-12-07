/* Native LiveArea toast notifications via SceShell / SceLsdb (3.60 & 3.65 retail),
 * plus SceLsdb import hook to suppress redundant [Foto]/[Photo] cards on claimed exports. */
#include "notify_vita.h"
#include "plat.h"
#include <psp2/io/stat.h>
#include <psp2/kernel/clib.h>
#include <psp2/kernel/modulemgr.h>
#include <psp2/kernel/processmgr.h>
#include <taihen.h>
#include <stdint.h>
#include <string.h>

typedef int (*notice_init_fn)(void *data);
typedef int (*set_utf8_fn)(void *data, const char *text, SceSize len);
typedef int (*notice_clean_fn)(void *data);
typedef int (*lsdb_send_fn)(void *data, int flags);

static notice_init_fn  g_init;
static set_utf8_fn     g_set_utf8;
static notice_clean_fn g_clean;
static lsdb_send_fn    g_send;
static SceUID          g_lsdb_hook = -1;
static tai_hook_ref_t  g_lsdb_ref;
static volatile int    g_sending_own;
static volatile uint64_t g_last_claim_us;
static tai_hook_ref_t st_ref; /* progress notification owner hook, below */
static SceUID st_hook = -1;

static const char *paf_cstr(const void *base, size_t off)
{
	uintptr_t addr = (uintptr_t)*(const char *const *)((const uint8_t *)base + off);
	return (addr >= 0x81000000u && addr < 0xE0000000u) ? (const char *)addr : "";
}

static int lsdb_send_patched(void *data, int flags)
{
	if (!g_sending_own && data && g_last_claim_us > 0) {
		uint64_t now_us = sceKernelGetProcessTimeWide();
		if (now_us >= g_last_claim_us && (now_us - g_last_claim_us) < 60000000ULL) {
			const char *sender = paf_cstr(data, 0x00);
			const char *icon   = paf_cstr(data, 0x30);
			const char *msg    = paf_cstr(data, 0xBC);
			const char *target = paf_cstr(data, 0xCC);
			const char *param  = paf_cstr(data, 0xD8);
			int is_photo =
				!strncmp(sender, "NPXS10004", 9) ||
				!strncmp(target, "NPXS10004", 9) ||
				sceClibStrstr(param, "photo:") != NULL ||
				sceClibStrstr(param, "NPXS10004") != NULL ||
				sceClibStrstr(icon, "ux0:bgdl/") != NULL ||
				sceClibStrstr(msg, "[Foto]") != NULL ||
				sceClibStrstr(msg, "[Photo]") != NULL ||
				sceClibStrstr(msg, "Foto") != NULL ||
				sceClibStrstr(msg, "Photo") != NULL;
			plat_log("lsdb suppress", is_photo);
			if (is_photo) return 0;
		}
	}
	return TAI_CONTINUE(int, g_lsdb_ref, data, flags);
}

static void resolve_off(SceUID modid, uint32_t off, void **out)
{
	SceKernelModuleInfo mod;
	memset(&mod, 0, sizeof(mod));
	mod.size = sizeof(mod);
	if (sceKernelGetModuleInfo(modid, &mod) < 0) return;
	if ((off & ~1u) >= mod.segments[0].memsz) return;
	*out = (void *)((uintptr_t)mod.segments[0].vaddr + off);
}

void notify_init(void)
{
	tai_module_info_t info;
	memset(&info, 0, sizeof(info));
	info.size = sizeof(info);
	if (taiGetModuleInfo("SceShell", &info) < 0) return;

	switch (info.module_nid) {
	case 0x0552F692: /* 3.60 retail */
		resolve_off(info.modid, 0x42930Cu | 1u, (void **)&g_init);
		resolve_off(info.modid, 0x408E14u | 1u, (void **)&g_set_utf8);
		resolve_off(info.modid, 0x4163E8u | 1u, (void **)&g_clean);
		break;
	case 0x6CB01295: /* 3.60 PDEL */
		resolve_off(info.modid, 0x41AA30u | 1u, (void **)&g_init);
		resolve_off(info.modid, 0x3FAD88u | 1u, (void **)&g_set_utf8);
		resolve_off(info.modid, 0x408298u | 1u, (void **)&g_clean);
		break;
	case 0x5549BF1F: /* 3.65 retail */
		resolve_off(info.modid, 0x429754u | 1u, (void **)&g_init);
		resolve_off(info.modid, 0x40925Cu | 1u, (void **)&g_set_utf8);
		resolve_off(info.modid, 0x416830u | 1u, (void **)&g_clean);
		break;
	default:
		break;
	}
	taiGetModuleExportFunc("SceLsdb", 0xFFFFFFFFu, 0x315B9FD6u, (uintptr_t *)&g_send);
	if (g_lsdb_hook < 0) {
		g_lsdb_hook = taiHookFunctionImport(
			&g_lsdb_ref, TAI_MAIN_MODULE, TAI_ANY_LIBRARY, 0x315B9FD6u, lsdb_send_patched);
	}
	plat_log("lsdb hook", g_lsdb_hook);
	plat_log("notify ready", (g_init && g_set_utf8 && g_clean && g_send) ? 1 : 0);
}

void notify_stop(void)
{
	if (st_hook >= 0) { taiHookRelease(st_hook, st_ref); st_hook = -1; }
	if (g_lsdb_hook >= 0) {
		taiHookRelease(g_lsdb_hook, g_lsdb_ref);
		g_lsdb_hook = -1;
	}
}

void notify_mark_claimed(void)
{
	g_last_claim_us = sceKernelGetProcessTimeWide();
}

void notify_send(const char *title, const char *msg, const char *job_icon)
{
	if (!g_init || !g_set_utf8 || !g_clean || !g_send) return;

	char text[192];
	if (title && title[0] && msg && msg[0])
		sceClibSnprintf(text, sizeof(text), "%s - %s", title, msg);
	else if (msg && msg[0])
		sceClibSnprintf(text, sizeof(text), "%s", msg);
	else
		sceClibSnprintf(text, sizeof(text), "VitaForge background download finished");

	SceIoStat st;
	const char *icon = job_icon && sceIoGetstat(job_icon, &st) >= 0 ? job_icon : "ux0:data/vitaforge/bgdl_icon.png";
	/* never ux0:bgdl/icon0.png: other stores (PSVitaHub) leave their logo there */
	if (icon != job_icon && sceIoGetstat(icon, &st) < 0) icon = "ux0:app/VITAFORGE/sce_sys/icon0.png";

	uint8_t data[0x100];
	memset(data, 0, sizeof(data));
	g_init(data);
	g_set_utf8(&data[0x00], "VITAFORGE", 9);
	g_set_utf8(&data[0x0C], "VFORGE", 6);
	data[0x2C] = 0x01;
	g_set_utf8(&data[0x30], icon, strlen(icon));
	g_set_utf8(&data[0xBC], text, strlen(text));
	*(uint32_t *)(&data[0x28]) = 0x00u; /* informational only */
	*(uint32_t *)(&data[0xFC]) = 0x10u;

	g_sending_own = 1;
	g_send(data, 1);
	g_sending_own = 0;
	g_clean(data);
}

/* ── Progress notification (SceNotificationUtilProgress) ──
 * Layout from playstation-shell-companion's on-device notes: two lines of 63 UTF-16
 * units + 0 each; Begin sends 0x570 bytes (a third line at 0x4F0 is the cancel question);
 * Begin's event handler is the word at 0x4E8 and must not be 0; progress is 0-100. */
#include <psp2/sysmodule.h>
#define NOTIFY_LIB 0x75602769u
typedef int (*prog_fn)(void *);
static prog_fn p_begin, p_update, p_finish;
static int p_found, p_live; /* p_found: 0 not looked, 1 ok, -1 unavailable */
typedef struct { uint16_t text[63]; int16_t s0; uint16_t sub[63]; int16_t s1; } ptext_t;
static union {
	struct { ptext_t t; uint8_t rest[0x4F0 - sizeof(ptext_t)]; uint16_t cancel[63]; int16_t s2; } begin;
	struct { ptext_t t; float progress; uint8_t reserved[0x38]; } update;
	struct { ptext_t t; char path[0x3E8]; } finish;
} P;

/* SceShell calls this when the user presses the progress notification's cancel button.
 * It was empty, so cancelling only hid the bar while the job ran on (2026-12-07).
 * SceShell's thread: only flags, the worker acts on it. */
static volatile int cancel_pressed, cancel_id;
static void p_event(int id) { cancel_id = id; cancel_pressed = 1; }
int notify_cancel_take(void)
{
	if (!cancel_pressed) return 0;
	cancel_pressed = 0;
	plat_log("notify cancel event", cancel_id);
	return p_live ? 1 : 0; /* a stale press after the bar ended changes nothing */
}

/* The notification's icon is its owner's bubble: SceShell asks sceAppMgrGetStatusByAppId
 * (0x47958DE5) about the caller right after Begin; the caller is SceShell (no app), so no icon.
 * For that one lookup, within 5 s of Begin, answer with our title id (title at 0xC, kind byte
 * at 0x70 = 0 app). A real app's answer is left alone. */
static char owner[12];
static volatile SceUInt64 owner_until;

static int status_as_owner(int app_id, uint8_t *st)
{
	int ret = TAI_CONTINUE(int, st_ref, app_id, st);
	SceUInt64 until = owner_until;
	if (!until || !st || sceKernelGetProcessTimeWide() > until) return ret;
	if (ret >= 0 && st[0x70] == 0 && strncmp((const char *)st + 0xC, "NPXS", 4)) return ret; /* an app's own */
	owner_until = 0;
	if (!owner[0]) return ret;
	if (ret < 0) memset(st, 0, 0x74);
	st[0x70] = 0;
	memset(st + 0xC, 0, 10);
	memcpy(st + 0xC, owner, strlen(owner) < 9 ? strlen(owner) : 9);
	plat_log("notify owner set", 1);
	return 0;
} /* "cancel" question: nothing to do, VitaForge pauses */

static int p_find(void)
{
	if (p_found) return p_found > 0;
	p_found = -1;
	uintptr_t f = 0;
	if (taiGetModuleExportFunc("SceNotificationUtil", NOTIFY_LIB, 0xFD0769B0u, &f) < 0 &&
	    sceSysmoduleLoadModule(SCE_SYSMODULE_NOTIFICATION_UTIL) < 0) return 0;
	if (taiGetModuleExportFunc("SceNotificationUtil", NOTIFY_LIB, 0xFD0769B0u, (uintptr_t *)&p_begin) < 0 ||
	    taiGetModuleExportFunc("SceNotificationUtil", NOTIFY_LIB, 0xD9890A65u, (uintptr_t *)&p_update) < 0 ||
	    taiGetModuleExportFunc("SceNotificationUtil", NOTIFY_LIB, 0x8CD688A1u, (uintptr_t *)&p_finish) < 0) return 0;
	p_found = 1;
	return 1;
}

/* UTF-8 (BMP) into a 63-unit line */
static void line16(uint16_t *to, const char *s)
{
	const unsigned char *p = (const unsigned char *)(s ? s : "");
	int n = 0;
	while (*p && n < 63) {
		uint32_t c = *p++;
		if (c >= 0xE0 && p[0] && p[1]) { c = (c & 0x0F) << 12 | (p[0] & 0x3F) << 6 | (p[1] & 0x3F); p += 2; }
		else if (c >= 0xC0 && p[0]) { c = (c & 0x1F) << 6 | (p[0] & 0x3F); p++; }
		else if (c >= 0x80) c = '?';
		to[n++] = (uint16_t)c;
	}
	while (n < 63) to[n++] = 0;
}

static char live_title[128], live_sub[128];
static int live_owner_is_us;

void notify_progress(const char *title, const char *sub, float percent, const char *title_id, const char *icon)
{
	(void)icon; /* the bar's icon is its owner's bubble; vitaforge_icon.suprx (which swapped it
	             * inside SceShell) crashed the shell twice on 2026-12-07 and was removed */
	if (!p_find()) return;
	/* a VPK and its data share one notification, and its owner (so its icon) is picked at
	 * Begin, when the game isn't installed yet: on the next job of it, once the game is in
	 * ux0:app, end the VitaForge-owned bar and begin one the game owns, with its own bubble */
	if (p_live && live_owner_is_us && title && strcmp(title, live_title) && title_id && strlen(title_id) == 9) {
		char app[24];
		SceIoStat ist;
		sceClibSnprintf(app, sizeof(app), "ux0:app/%s", title_id);
		if (sceIoGetstat(app, &ist) >= 0) notify_progress_end(live_title, live_sub);
	}
	sceClibSnprintf(live_title, sizeof(live_title), "%s", title ? title : "");
	sceClibSnprintf(live_sub, sizeof(live_sub), "%s", sub ? sub : "");
	if (st_hook < 0)
		st_hook = taiHookFunctionImport(&st_ref, TAI_MAIN_MODULE, TAI_ANY_LIBRARY, 0x47958DE5u, status_as_owner);
	memset(&P, 0, sizeof(P));
	if (!p_live) {
		line16(P.begin.t.text, title);
		line16(P.begin.t.sub, sub);
		line16(P.begin.cancel, "VitaForge");
		void (*h)(int) = p_event;
		memcpy((uint8_t *)&P.begin + 0x4E8, &h, sizeof(h));
		/* the game's bubble once installed (updates), else VitaForge's */
		char app[24];
		SceIoStat ist;
		sceClibSnprintf(app, sizeof(app), "ux0:app/%s", title_id ? title_id : "");
		const char *o = title_id && strlen(title_id) == 9 && sceIoGetstat(app, &ist) >= 0 ? title_id : "VITAFORGE";
		sceClibSnprintf(owner, sizeof(owner), "%s", o);
		live_owner_is_us = !strcmp(o, "VITAFORGE");
		owner_until = sceKernelGetProcessTimeWide() + 5000000ull;
		int rc = p_begin(&P.begin);
		plat_log("progress notify begin", rc);
		if (rc < 0) { p_found = -1; return; } /* not tried again this boot */
		p_live = 1;
		return;
	}
	line16(P.update.t.text, title);
	line16(P.update.t.sub, sub);
	P.update.progress = percent < 0 ? 0 : percent > 100 ? 100 : percent;
	p_update(&P.update);
}

int notify_progress_live(void) { return p_live; }

void notify_progress_end(const char *title, const char *sub)
{
	if (!p_live) return;
	p_live = 0;
	memset(&P, 0, sizeof(P));
	line16(P.finish.t.text, title);
	line16(P.finish.t.sub, sub);
	plat_log("progress notify finish", p_finish(&P.finish));
}
