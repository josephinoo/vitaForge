/* Extracts a VPK, generates sce_sys/package/head.bin, and promotes via ScePromoterUtil. */
#include "vpk_vita.h"
#include "head_template.h"
#include "plat.h"
#include <bearssl.h>
#include <psp2/io/dirent.h>
#include <psp2/io/fcntl.h>
#include <psp2/io/stat.h>
#include <psp2/kernel/clib.h>
#include <psp2/kernel/threadmgr.h>
#include <psp2/promoterutil.h>
#include <psp2/appmgr.h>
#include <psp2/sysmodule.h>
#include <stdint.h>
#include <string.h>

#define VPK_STAGE "ux0:data/vitaforge/bg_vpk_stage"

static int path_exists(const char *p)
{
	SceIoStat st;
	return sceIoGetstat(p, &st) >= 0;
}

static uint32_t rd_le32(const uint8_t *p)
{
	return (uint32_t)p[0] | ((uint32_t)p[1] << 8) | ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
}

static uint16_t rd_le16(const uint8_t *p)
{
	return (uint16_t)p[0] | ((uint16_t)p[1] << 8);
}

static uint32_t rd_be32(const uint8_t *p)
{
	return ((uint32_t)p[0] << 24) | ((uint32_t)p[1] << 16) | ((uint32_t)p[2] << 8) | (uint32_t)p[3];
}

static void fpkg_hmac(const uint8_t *data, size_t len, uint8_t out[16])
{
	br_sha1_context ctx;
	uint8_t first[20], block[64], second[20];
	br_sha1_init(&ctx);
	br_sha1_update(&ctx, data, len);
	br_sha1_out(&ctx, first);

	memset(block, 0, sizeof(block));
	memcpy(block + 0, first + 4, 8);
	memcpy(block + 8, first + 4, 8);
	memcpy(block + 16, first + 12, 4);
	block[20] = first[16];
	block[21] = first[1];
	block[22] = first[2];
	block[23] = first[3];
	memcpy(block + 24, block + 16, 8);

	br_sha1_init(&ctx);
	br_sha1_update(&ctx, block, sizeof(block));
	br_sha1_out(&ctx, second);
	memcpy(out, second, 16);
}

static int build_head_bin(const char *stage, char *tid_out)
{
	char path[256];
	sceClibSnprintf(path, sizeof(path), "%s/sce_sys/param.sfo", stage);
	SceUID fd = sceIoOpen(path, SCE_O_RDONLY, 0);
	if (fd < 0) return -1;
	uint8_t *sfo = (uint8_t *)plat_alloc(32 * 1024);
	if (!sfo) { sceIoClose(fd); return -1; }
	int sfo_len = sceIoRead(fd, sfo, 32 * 1024);
	sceIoClose(fd);
	if (sfo_len < 0x14 || memcmp(sfo, "\0PSF", 4) != 0) {
		plat_free(sfo);
		return -1;
	}

	uint32_t key_off = rd_le32(&sfo[8]);
	uint32_t data_off = rd_le32(&sfo[12]);
	uint32_t count = rd_le32(&sfo[16]);
	char title_id[16] = { 0 }, content_id[48] = { 0 };
	for (uint32_t i = 0; i < count && (0x14u + i * 16u + 16u) <= (uint32_t)sfo_len; i++) {
		size_t e = 0x14u + i * 16u;
		uint16_t k = rd_le16(&sfo[e]);
		uint32_t dlen = rd_le32(&sfo[e + 4]);
		uint32_t doff = rd_le32(&sfo[e + 12]);
		if (key_off + k >= (uint32_t)sfo_len || data_off + doff + dlen > (uint32_t)sfo_len) continue;
		const char *kn = (const char *)&sfo[key_off + k];
		if (!strcmp(kn, "TITLE_ID") && dlen <= sizeof(title_id)) {
			memcpy(title_id, &sfo[data_off + doff], dlen);
			title_id[sizeof(title_id) - 1] = 0;
		} else if (!strcmp(kn, "CONTENT_ID") && dlen <= sizeof(content_id)) {
			memcpy(content_id, &sfo[data_off + doff], dlen);
			content_id[sizeof(content_id) - 1] = 0;
		}
	}
	plat_free(sfo);

	if (strlen(title_id) != 9) return -1;
	memcpy(tid_out, title_id, 10);
	sceClibSnprintf(path, sizeof(path), "%s/sce_sys/package/head.bin", stage);
	if (path_exists(path)) return 0;
	if (!content_id[0]) {
		sceClibSnprintf(content_id, sizeof(content_id), "EP9000-%s_00-0000000000000000", title_id);
	}

	uint8_t head[1072];
	memcpy(head, k_head_template, sizeof(head));
	memset(&head[0x30], 0, 48);
	size_t cid_len = strlen(content_id);
	if (cid_len > 48) cid_len = 48;
	memcpy(&head[0x30], content_id, cid_len);

	uint8_t hmac[16];
	uint32_t header_len = rd_be32(&head[0xD0]);
	uint32_t info_off = rd_be32(&head[0x08]);
	uint32_t info_len = rd_be32(&head[0x10]);
	uint32_t info_hmac_off = rd_be32(&head[0xD4]);
	uint32_t whole_len = rd_be32(&head[0xE8]);
	if (header_len + 16 > sizeof(head) || info_off + info_len > sizeof(head) ||
	    info_len < 64 || info_hmac_off + 16 > sizeof(head) || whole_len + 16 > sizeof(head)) {
		return -1;
	}

	fpkg_hmac(head, header_len, hmac);
	memcpy(&head[header_len], hmac, 16);
	fpkg_hmac(&head[info_off], info_len - 64, hmac);
	memcpy(&head[info_hmac_off], hmac, 16);
	fpkg_hmac(head, whole_len, hmac);
	memcpy(&head[whole_len], hmac, 16);

	sceClibSnprintf(path, sizeof(path), "%s/sce_sys/package", stage);
	plat_mkdir_p(path);
	sceClibSnprintf(path, sizeof(path), "%s/sce_sys/package/head.bin", stage);
	SceUID out = sceIoOpen(path, SCE_O_WRONLY | SCE_O_CREAT | SCE_O_TRUNC, 0777);
	if (out < 0) return -1;
	int w = sceIoWrite(out, head, sizeof(head));
	sceIoClose(out);
	return w == (int)sizeof(head) ? 0 : -1;
}

static void rm_tree(const char *dir, int depth)
{
	if (depth > 16) return;
	SceUID dfd = sceIoDopen(dir);
	if (dfd < 0) return;
	SceIoDirent ent;
	while (sceIoDread(dfd, &ent) > 0) {
		if (!strcmp(ent.d_name, ".") || !strcmp(ent.d_name, "..")) continue;
		char child[512];
		sceClibSnprintf(child, sizeof(child), "%s/%s", dir, ent.d_name);
		if (SCE_S_ISDIR(ent.d_stat.st_mode)) rm_tree(child, depth + 1);
		else sceIoRemove(child);
	}
	sceIoDclose(dfd);
	sceIoRmdir(dir);
}

int sceAppMgrGetStatusByName(const char *name, void *status);
int sceAppMgrQuitApp(SceUID app_id);

/* An app that has just exited can still hold its AppMgr record, and updating it over that
 * record fails: release it first (as BHBB does before PromotePkgWithRif). */
static void release_app(const char *tid)
{
	if (plat_app_running(tid) != 0) return; /* running (VitaForge updating itself): never kill it */
	uint32_t status[32];
	memset(status, 0, sizeof(status));
	int r = sceAppMgrGetStatusByName(tid, status);
	plat_log("promoter app record", r);
	if (r >= 0) plat_log("promoter release app", sceAppMgrQuitApp((SceUID)status[0x30 / 4]));
}

static int promote_dir(const char *stage, const char *tid)
{
	if (tid && tid[0]) release_app(tid);
	int paf_loaded = 0, prom_loaded = 0;
	if (sceSysmoduleIsLoadedInternal(SCE_SYSMODULE_INTERNAL_PAF) < 0) {
		uint32_t ptr[0x100];
		memset(ptr, 0, sizeof(ptr));
		ptr[1] = (uint32_t)(uintptr_t)&ptr[0];
		uint32_t argp[5] = { 0x400000u, 0xEA60u, 0x40000u, 0u, 0u };
		if (sceSysmoduleLoadModuleInternalWithArg(
		        SCE_SYSMODULE_INTERNAL_PAF, sizeof(argp), argp,
		        (SceSysmoduleOpt *)ptr) >= 0) {
			paf_loaded = 1;
		}
	}
	if (sceSysmoduleIsLoadedInternal(SCE_SYSMODULE_INTERNAL_PROMOTER_UTIL) < 0) {
		if (sceSysmoduleLoadModuleInternal(SCE_SYSMODULE_INTERNAL_PROMOTER_UTIL) >= 0)
			prom_loaded = 1;
	}

	int ok = 0;
	uint64_t ti = plat_us();
	int r_init = scePromoterUtilityInit();
	plat_log("promoter init ms", (int64_t)((plat_us() - ti) / 1000));
	plat_log("promoter init", r_init);
	if (r_init >= 0) {
		uint64_t t0 = plat_us();
		int res = scePromoterUtilityPromotePkgWithRif(stage, 1);
		plat_log("promoter withrif rc", res);
		plat_log("promoter withrif ms", (int64_t)((plat_us() - t0) / 1000));
		if (res < 0) {
			t0 = plat_us();
			res = scePromoterUtilityPromotePkg(stage, 0);
			plat_log("promoter fallback ms", (int64_t)((plat_us() - t0) / 1000));
		}
		plat_log("promoter start", res);
		if (res >= 0) {
			for (int polls = 0; polls < 6000; polls++) {
				int state = 0;
				if (scePromoterUtilityGetState(&state) < 0 || state == 0) break;
				sceKernelDelayThread(250 * 1000); /* 15 ms polls woke SceShell's core 66x a second through the whole install */
			}
			int op_res = 0;
			scePromoterUtilityGetResult(&op_res);
			plat_log("promoter res", op_res);
			ok = (!path_exists(stage) || op_res == 0);
		}
		scePromoterUtilityExit();
	}

	if (prom_loaded) sceSysmoduleUnloadModuleInternal(SCE_SYSMODULE_INTERNAL_PROMOTER_UTIL);
	if (paf_loaded) {
		SceSysmoduleOpt opt;
		memset(&opt, 0, sizeof(opt));
		sceSysmoduleUnloadModuleInternalWithArg(SCE_SYSMODULE_INTERNAL_PAF, 0, NULL, &opt);
	}
	return ok ? 0 : -1;
}

int vpk_install(const char *vpk_path, zipx_progress cb, void *user, char tid[16])
{
	rm_tree(VPK_STAGE, 0);
	sceIoMkdir(VPK_STAGE, 0777);
	plat_log("vpk extract start", 0);
	int rc = zipx_extract(vpk_path, VPK_STAGE, ZIPX_DIRECT, cb, user); /* a fresh stage folder */
	plat_log("vpk extract done", rc);
	if (rc) {
		rm_tree(VPK_STAGE, 0);
		return rc;
	}
	/* Never promote a package without an eboot: it would replace a working app. */
	if (!path_exists(VPK_STAGE "/eboot.bin")) {
		plat_log("no eboot.bin in package", 0);
		rm_tree(VPK_STAGE, 0);
		return ZIPX_E_FORMAT;
	}
	int hb = build_head_bin(VPK_STAGE, tid);
	if (hb) {
		plat_log("head_bin", hb);
		rm_tree(VPK_STAGE, 0);
		return ZIPX_E_FORMAT;
	}
	int pr = promote_dir(VPK_STAGE, tid);
	rm_tree(VPK_STAGE, 0);
	return pr ? ZIPX_E_IO : 0;
}
