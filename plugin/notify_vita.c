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
