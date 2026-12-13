/* Our native-bar "photos" are ZIPs, so SceShell's ExportFile fails at 100%. The hook
 * moves the finished file to the job's dest and reports success.
 * Offsets per SceShell module NID are the ones PSVitaHub ships (3.60-3.73). */
#include "bgproxy.h"
#include "jobs.h"
#include "notify_vita.h"
#include "plat.h"
#include "proxy_vita.h"
#include <psp2/kernel/modulemgr.h>
#include <psp2/kernel/clib.h>
#include <psp2/kernel/processmgr.h>
#include <taihen.h>
#include <string.h>

static tai_hook_ref_t ref;
static SceUID hook = -1;
static char qdir_[128];

static int export_file(uint32_t *data)
{
	if (data && data[0]) {
		uint32_t id = *(uint32_t *)data[0];
		char dir[] = "ux0:bgdl/t/00000000";
		for (int i = 0; i < 8; i++) dir[sizeof(dir) - 2 - i] = "0123456789abcdef"[(id >> (4 * i)) & 15];
		char jid[64] = { 0 };
		int claimed = bg_claim(qdir_, dir, jid, sizeof(jid));
		if (claimed == BG_MIRROR) {
			/* progress card done: the worker finished first, so patch the card to open the game now */
			static char job[4096];
			char p[600], tid[16] = { 0 };
			sceClibSnprintf(p, sizeof(p), "%s%s.job", qdir_, jid);
			int fd = plat_open(p, PLAT_R), n = 0;
			if (fd >= 0) { n = plat_read(fd, job, sizeof(job) - 1); plat_close(fd); }
			job[n > 0 ? n : 0] = 0;
			kv_get(job, "title_id", tid, sizeof(tid));
			notify_completed(qdir_, jid, tid);
		}
		if (claimed) {
			notify_mark_claimed();
			plat_log("export claimed", id);
			return 0;
		}
		plat_log("export not ours/short", id);
	}
	return TAI_CONTINUE(int, ref, data);
}

/* ---- finished jobs: patch the native card, and send its tap to the game instead of Photos ---- */

static uint32_t le32(const uint8_t *p) { return p[0] | p[1] << 8 | p[2] << 16 | (uint32_t)p[3] << 24; }
static void put32(uint8_t *p, uint32_t v) { p[0] = v; p[1] = v >> 8; p[2] = v >> 16; p[3] = v >> 24; }

/* d*.pdb = 4-byte header, then {key, size, cap, data[cap]} records. Copies src into dst
 * with key's value replaced (or appended). Returns the new length, 0 if malformed / no room. */
static size_t pdb_upsert(const uint8_t *src, size_t len, uint8_t *dst, size_t cap,
                         uint32_t key, const void *val, uint32_t vsz)
{
	size_t in = 4, out = 4;
	int done = 0;
	if (len < 4) return 0;
	memcpy(dst, src, 4);
	while (in + 12 <= len) {
		uint32_t k = le32(src + in), sz = le32(src + in + 4), c = le32(src + in + 8);
		in += 12;
		if (c > len - in || sz > c) return 0;
		const uint8_t *data = src + in;
		uint32_t nsz = sz, ncap = c;
		if (k == key) { nsz = vsz; ncap = c >= vsz ? c : vsz; data = val; done = 1; }
		if (out + 12 + ncap > cap) return 0;
		put32(dst + out, k); put32(dst + out + 4, nsz); put32(dst + out + 8, ncap);
		memset(dst + out + 12, 0, ncap);
		memcpy(dst + out + 12, data, k == key ? vsz : c);
		out += 12 + ncap;
		in += c;
	}
	if (!done) {
		if (out + 12 + vsz > cap) return 0;
		put32(dst + out, key); put32(dst + out + 4, vsz); put32(dst + out + 8, vsz);
		memcpy(dst + out + 12, val, vsz);
		out += 12 + vsz;
	}
	return out;
}

#define PDB_CAP 8192
static void patch_pdb(const char *dir, const char *tid, int app)
{
	uint8_t *a = plat_alloc(PDB_CAP), *b = plat_alloc(PDB_CAP);
	char cid[64], uri[48], path[96], tmp[100];
	if (!a || !b) goto out;
	if (app) {
		sceClibSnprintf(cid, sizeof(cid), "EP9000-%s_00-0000000000000000", tid);
		sceClibSnprintf(uri, sizeof(uri), "psgm:play?titleid=%s", tid);
	}
	for (int f = 0; f < 2; f++) {
		sceClibSnprintf(path, sizeof(path), "%s/d%d.pdb", dir, f);
		int fd = plat_open(path, PLAT_R);
		if (fd < 0) continue;
		int n = plat_read(fd, a, PDB_CAP - 512);
		plat_close(fd);
		if (n < 16) continue;
		size_t len = (size_t)n;
		uint8_t *cur = a, *nxt = b;
#define PUT(k, v, sz) do { size_t l = pdb_upsert(cur, len, nxt, PDB_CAP, (k), (v), (sz)); \
		if (l) { uint8_t *t = cur; cur = nxt; nxt = t; len = l; } } while (0)
		/* 0x68 error, 0x6B/0x6C card type (0x16 app, 0 none), 0x6D phase (3 done) */
		uint32_t zero = 0, type = app ? 0x16 : 0, phase = 3;
		if (app) {
			PUT(0xCC, tid, (uint32_t)strlen(tid) + 1);
			PUT(0xD9, cid, (uint32_t)strlen(cid) + 1);
			PUT(0xD5, uri, (uint32_t)strlen(uri) + 1);
		}
		PUT(0x68, &zero, 4);
		PUT(0x6B, &type, 4);
		PUT(0x6C, &type, 4);
		PUT(0x6D, &phase, 4);
#undef PUT
		sceClibSnprintf(tmp, sizeof(tmp), "%s.tmp", path);
		fd = plat_open(tmp, PLAT_W);
		if (fd < 0) continue;
		int w = plat_write(fd, cur, (uint32_t)len);
		plat_close(fd);
		if (w == (int)len) { plat_remove(path); plat_rename(tmp, path); }
		else plat_remove(tmp);
	}
	plat_log("pdb patched app", app);
out:
	if (a) plat_free(a);
	if (b) plat_free(b);
}

/* Recently finished jobs, for redirecting their card's tap. */
/* shortcut: written by the worker thread, read by shell launch hooks without a lock; slots are only overwritten when 8+ jobs finish, upgrade to an LwMutex if that races in practice */
#define NOTES 8
static struct { char folder[12], tid[12]; int app, used; SceUInt64 at; } notes[NOTES];

static int valid_tid(const char *t)
{
	if (strlen(t) != 9) return 0;
	for (int i = 0; i < 9; i++)
		if (!((t[i] >= 'A' && t[i] <= 'Z') || (t[i] >= '0' && t[i] <= '9'))) return 0;
	return 1;
}

static int app_installed(const char *tid)
{
	char p[32];
	sceClibSnprintf(p, sizeof(p), "ux0:app/%s", tid);
	return valid_tid(tid) && plat_file_size(p) >= 0;
}

void notify_completed(const char *qdir, const char *id, const char *title_id)
{
	char p[600], dir[32] = { 0 };
	sceClibSnprintf(p, sizeof(p), "%s%s.folder", qdir, id);
	int fd = plat_open(p, PLAT_R);
	if (fd < 0) return; /* not a native-bar job */
	int n = plat_read(fd, dir, sizeof(dir) - 1);
	plat_close(fd);
	plat_remove(p);
	if (n < 19 || strncmp(dir, "ux0:bgdl/t/", 11)) return;
	dir[19] = 0;
	int app = title_id && app_installed(title_id);
	patch_pdb(dir, app ? title_id : "", app);
	int slot = 0;
	for (int i = 1; i < NOTES; i++) if (notes[i].at < notes[slot].at) slot = i;
	memcpy(notes[slot].folder, dir + 11, 9);
	sceClibSnprintf(notes[slot].tid, sizeof(notes[slot].tid), "%s", app ? title_id : "");
	notes[slot].app = app;
	notes[slot].used = 0;
	notes[slot].at = sceKernelGetProcessTimeWide();
}

/* The note a Photos launch belongs to: its folder named in the launch string, else the newest unused
 * one finished in the last 10 min (older ones would hijack a real screenshot notification). */
static int note_for(const char *hint)
{
	int best = -1;
	SceUInt64 now = sceKernelGetProcessTimeWide();
	for (int i = 0; i < NOTES; i++) {
		if (!notes[i].at) continue;
		if (hint && sceClibStrstr(hint, notes[i].folder)) return i;
		if (now - notes[i].at > 600ULL * 1000 * 1000) continue;
		if (!notes[i].used && (best < 0 || notes[i].at > notes[best].at)) best = i;
	}
	return best;
}

static int is_photo(const char *s)
{
	return s && (sceClibStrstr(s, "photo:") || sceClibStrstr(s, "NPXS10004"));
}

static tai_hook_ref_t uri_ref, name2_ref, name_ref;
static SceUID uri_hook = -1, name2_hook = -1, name_hook = -1;

static int launch_uri(int flags, const char *uri)
{
	int i = is_photo(uri) ? note_for(uri) : -1;
	if (i >= 0) {
		notes[i].used = 1;
		plat_log("tap redirect app", notes[i].app);
		if (!notes[i].app) return 0; /* data job: nothing to open, and never Photos */
		char play[40];
		sceClibSnprintf(play, sizeof(play), "psgm:play?titleid=%s", notes[i].tid);
		return TAI_CONTINUE(int, uri_ref, 0x20000, play);
	}
	return TAI_CONTINUE(int, uri_ref, flags, uri);
}

/* Only parameterised Photos launches (notification taps); a plain bubble tap has no param. */
static int photo_tap(const char *name, const char *param)
{
	if (!name || strcmp(name, "NPXS10004") || !param || !param[0]) return -1;
	int i = note_for(param);
	if (i >= 0) notes[i].used = 1;
	return i;
}

static SceUID launch_name2(const char *name, const char *param, void *opt)
{
	int i = photo_tap(name, param);
	if (i >= 0) return notes[i].app ? TAI_CONTINUE(SceUID, name2_ref, notes[i].tid, NULL, opt) : 0;
	return TAI_CONTINUE(SceUID, name2_ref, name, param, opt);
}

static int launch_name(int flags, const char *name, const char *param)
{
	int i = photo_tap(name, param);
	if (i >= 0) return notes[i].app ? TAI_CONTINUE(int, name_ref, flags, notes[i].tid, NULL) : 0;
	return TAI_CONTINUE(int, name_ref, flags, name, param);
}

static uint32_t offset_for(uint32_t nid)
{
	switch (nid) {
	case 0x0552F692: return 0x1163F6; /* 3.60 retail */
	case 0x6CB01295: return 0x111D5A; /* 3.60 PDEL */
	case 0xEAB89D5C: return 0x112756; /* 3.60 PTEL */
	case 0x5549BF1F: case 0x34B4D82E: case 0x12DAC0F3: case 0x0703C828: case 0x2053B5A5:
	case 0xF476E785: case 0x939FFBE9: case 0x734D476A: return 0x11644E; /* 3.65-3.73 retail */
	case 0xE6A02F2B: return 0x111DB2; /* 3.65 PDEL */
	case 0x587F9CED: return 0x1127AE; /* 3.65 PTEL */
	default: return 0;
	}
}

int hook_start(const char *qdir)
{
	strncpy(qdir_, qdir, sizeof(qdir_) - 1);
	tai_module_info_t info;
	memset(&info, 0, sizeof(info));
	info.size = sizeof(info);
	if (taiGetModuleInfo("SceShell", &info) < 0) return 0;
	plat_log("sceshell nid", info.module_nid);
	uint32_t off = offset_for(info.module_nid);
	if (!off) return 0;
	SceKernelModuleInfo mod;
	memset(&mod, 0, sizeof(mod));
	mod.size = sizeof(mod);
	if (sceKernelGetModuleInfo(info.modid, &mod) < 0 || off + 2 > mod.segments[0].memsz) return 0;
	/* never hook blind: the target must start like a Thumb function (push / push.w) */
	uint16_t op = *(const uint16_t *)((const char *)mod.segments[0].vaddr + off);
	plat_log("export prologue", op);
	if ((op & 0xFE00) != 0xB400 && op != 0xE92D) return 0;
	hook = taiHookFunctionOffset(&ref, info.modid, 0, off, 1, export_file);
	plat_log("export hook", hook);
	if (hook < 0) return 0;
	/* import hooks only (PSVitaHub: never export-hook the SceDriverUser thunks); a miss just skips the redirect */
	uri_hook = taiHookFunctionImport(&uri_ref, TAI_MAIN_MODULE, TAI_ANY_LIBRARY, 0x003C634F, launch_uri);
	name2_hook = taiHookFunctionImport(&name2_ref, TAI_MAIN_MODULE, TAI_ANY_LIBRARY, 0x6412F2D4, launch_name2);
	name_hook = taiHookFunctionImport(&name_ref, TAI_MAIN_MODULE, TAI_ANY_LIBRARY, 0xA1D43805, launch_name);
	plat_log("launch hooks uri", uri_hook);
	plat_log("launch hooks name2", name2_hook);
	plat_log("launch hooks name", name_hook);
	return 1;
}

void hook_stop(void)
{
	if (name_hook >= 0) taiHookRelease(name_hook, name_ref);
	if (name2_hook >= 0) taiHookRelease(name2_hook, name2_ref);
	if (uri_hook >= 0) taiHookRelease(uri_hook, uri_ref);
	if (hook >= 0) taiHookRelease(hook, ref);
	hook = uri_hook = name2_hook = name_hook = -1;
}
