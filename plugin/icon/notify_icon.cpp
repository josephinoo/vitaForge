/* vitaforge_icon.suprx: puts the downloading game's picture on SceShell's progress notification.
 *
 * SceNotificationUtil's progress notification has no icon of its own: SceShell draws the owning
 * app's bubble icon, which for a game that is not installed (and for every PSP/PS1 game) is
 * VitaForge's. Loaded into SceShell by vitaforge_bg.suprx; nothing on the card changes.
 *
 * v2, event-driven (v1 walked indicator_plugin's tree on SceShell's UI thread every few frames
 * and froze the Vita, 2026-12-07). indicator_plugin.rco builds the notification list from
 * templates, not pages: template h00002568 is a row (list_item, icon button H0F72FD33) and
 * h000028D8 its progress bar. We hook Plugin::TemplateOpen and act only when that progress bar
 * template is opened, i.e. only while the notification panel is being built:
 *   - the hook records the parent widget (no I/O, no walk);
 *   - the next UI tick climbs at most 8 parents to the row, checks the row's few texts for our
 *     title and sets the icon's texture from a PNG already in memory;
 *   - with nothing pending, the UI tick is one load and a return.
 * The PNG is read on the bg worker thread (vfi_set), never on the UI thread.
 *
 * Kept apart from vitaforge_bg.suprx on purpose: it imports PAF, and a firmware without one of
 * those NIDs then refuses only this module, never the downloads.
 *
 * Technique (PAF widgets changed on SceShell's UI thread through MainThreadCallList, textures
 * from Surface::Load into the plugin's own surface pool at Plugin+0xD4) follows
 * playstation-shell-companion and ElevenMPV-A (GPL-3.0), as does VitaForge. */
#include <limits> /* paf/std/vector uses std::numeric_limits without including it */
#include <paf.h>
#include <psp2/io/fcntl.h>
#include <psp2/kernel/clib.h>
#include <psp2/kernel/threadmgr.h>
#include <psp2/kernel/modulemgr.h>
#include <taihen.h>

namespace {

const char *const kLog = "ux0:data/vitaforge/bg/icon.log";
const int kPluginSurfacePool = 0xD4;
const int kMaxPng = 64 * 1024; /* the staged icon is a 128x128 PNG */
const uint32_t kLibToplevel = 0x4D9A9DD0u;
const uint32_t kNidTemplateOpen = 0xAB0DB9B0u; /* Plugin::TemplateOpen(Widget*, IDParam const&, TemplateOpenParam const&) */
const uint32_t kTplProgressBar = 0x000028D8u;  /* indicator_plugin.rco template h000028D8 */
const uint32_t kRowIconButton = 0x0F72FD33u;   /* list_item's button H0F72FD33 */
const int kMaxClimb = 8;
const int kMaxRowNodes = 80;
const uint32_t kTplNotifyRow = 0x7678DE85u; /* hardware log 2026-12-07: a notification row, opened into scroll_view_parent */
const int kPendingTicks = 30; /* the row's texts may be opened a few frames after its bar */

bool userPtr(const void *p) {
    uintptr_t a = (uintptr_t)p;
    return a >= 0x81000000u && a < 0xE0000000u && !(a & 3);
}

/* Written by the worker thread, read on the UI thread: a lock, never waited on from the UI side. */
SceUID g_lock = -1;
char g_title[128];   /* the notification's first line: the game's name */
char g_png[256];     /* its staged picture's path, "" for none */
uint8_t g_pngBuf[kMaxPng];
int g_pngLen;        /* bytes of g_png in g_pngBuf, 0 if unreadable */
int g_pngSerial;     /* bumped when g_pngBuf changes */

/* Written by the TemplateOpen hook (UI thread), read by the UI tick: same thread, no lock. */
paf::ui::Widget *volatile g_pending;
int g_pendingTicks;

/* UI thread only. */
paf::Plugin *g_indicator;
int g_loadedSerial = -1;
paf::graph::Surface *g_surface; /* the loaded picture, one reference held */
int g_logLines;
int g_hookCalls;
/* diagnosis while a job is on (vfi_set with a picture): what the hook saw, logged by the tick */
struct Seen { uint32_t hash; uint8_t ours, depth; const char *parentType, *rowType; };
Seen g_seen[32];
volatile int g_nSeen;
int g_seenLogged;
volatile int g_active;
int g_activeLogged;
int g_mismatchLogged;
uint8_t g_uiBuf[kMaxPng];

tai_hook_ref_t g_tplRef;
SceUID g_tplHook = -1;

/* An intrusive_ptr the module fills itself: setting it adds no reference, and it is never
 * destroyed, so nothing is released behind our back (playstation-shell-companion's TexRef). */
struct TexPtr : paf::intrusive_ptr<paf::graph::Surface> {
    void set(paf::graph::Surface *s) { m_ptr = s; }
};
union TexRef {
    TexPtr ptr;
    explicit TexRef(paf::graph::Surface *s) : ptr() { ptr.set(s); }
    ~TexRef() {}
};

void logLine(const char *fmt, ...) {
    if (g_logLines > 200) return; /* diagnostics only: never let it grow */
    g_logLines++;
    char line[256];
    va_list ap;
    va_start(ap, fmt);
    int n = sceClibVsnprintf(line, sizeof(line) - 1, fmt, ap);
    va_end(ap);
    if (n < 0) return;
    if (n > (int)sizeof(line) - 2) n = sizeof(line) - 2;
    line[n++] = '\n';
    SceUID fd = sceIoOpen(kLog, SCE_O_WRONLY | SCE_O_CREAT | SCE_O_APPEND, 0666);
    if (fd >= 0) {
        sceIoWrite(fd, line, n);
        sceIoClose(fd);
    }
}

/* UTF-16 widget text holds `title` (ASCII/Latin-1 compare, enough to tell our row apart). */
bool textHas(paf::ui::Widget *w, const char *title) {
    paf::wstring s;
    if (w->GetString(s) < 0) return false;
    const wchar_t *t = s.c_str();
    int tl = (int)sceClibStrnlen(title, 127);
    if (!t || !tl) return false;
    for (int i = 0; t[i]; i++) {
        int j = 0;
        while (j < tl && t[i + j] && (unsigned)t[i + j] == (unsigned char)title[j]) j++;
        if (j == tl) return true;
    }
    return false;
}

/* Our title in the row's texts; `left` caps the nodes looked at. */
bool rowHas(paf::ui::Widget *w, const char *title, int &left) {
    if (!w || left-- <= 0) return false;
    if (w->IsInherit("Text") && textHas(w, title)) return true;
    int n = w->GetChildrenNum();
    for (int i = 0; i < n && left > 0; i++)
        if (rowHas(w->GetChild(i), title, left)) return true;
    return false;
}

int g_dumped;
void dumpTree(paf::ui::Widget *w, int depth, int &left) {
    if (!w || !userPtr(w) || depth > 8 || left <= 0) return;
    left--;
    const char *type = w->GetTypeName();
    TexRef ref(NULL);
    w->GetTexture(ref.ptr);
    paf::graph::Surface *tex = ref.ptr.get();
    if (tex) tex->UnsafeRelease();
    logLine("%*s%s id=0x%08X ch=%d tex=%p", depth * 2, "", type ? type : "?", w->GetName().GetIDHash(), w->GetChildrenNum(), tex);
    int n = w->GetChildrenNum();
    for (int i = 0; i < n && left > 0; i++) dumpTree(w->GetChild(i), depth + 1, left);
}

/* The row's icon: the first plane/button in it that shows a texture, outside bars and texts. */
paf::ui::Widget *iconOf(paf::ui::Widget *w, int depth) {
    if (!w || !userPtr(w) || depth > 8 || w->IsInherit("ProgressBar") || w->IsInherit("Text")) return NULL;
    if (depth > 0 && (w->IsInherit("Plane") || w->IsInherit("ButtonBase"))) {
        TexRef ref(NULL);
        w->GetTexture(ref.ptr);
        paf::graph::Surface *tex = ref.ptr.get();
        if (tex) { tex->UnsafeRelease(); return w; }
    }
    int n = w->GetChildrenNum();
    for (int i = 0; i < n; i++)
        if (paf::ui::Widget *hit = iconOf(w->GetChild(i), depth + 1)) return hit;
    return NULL;
}

void dropSurface() {
    if (g_surface) g_surface->Release();
    g_surface = NULL;
    g_loadedSerial = -1;
}

/* Decodes the worker's PNG bytes (copied under the lock) into a surface; no file I/O here. */
bool loadSurface(paf::Plugin *plugin) {
    if (sceKernelTryLockMutex(g_lock, 1) < 0) return g_surface != NULL;
    int serial = g_pngSerial, len = g_pngLen;
    if (serial != g_loadedSerial && len > 0) sceClibMemcpy(g_uiBuf, g_pngBuf, len);
    sceKernelUnlockMutex(g_lock, 1);
    if (serial == g_loadedSerial) return g_surface != NULL;
    dropSurface();
    if (len <= 0) return false;
    paf::graph::SurfacePool *pool = *(paf::graph::SurfacePool **)((char *)plugin + kPluginSurfacePool);
    if (!pool) return false;
    /* built in place and never destroyed: its one reference becomes g_surface's */
    union Loaded {
        paf::intrusive_ptr<paf::graph::Surface> ptr;
        Loaded(paf::graph::SurfacePool *p, void *b, int64_t s) : ptr(paf::graph::Surface::Load(p, b, s, NULL)) {}
        ~Loaded() {}
    } loaded(pool, g_uiBuf, len);
    g_surface = loaded.ptr.get();
    if (!g_surface) {
        logLine("png would not decode (%d bytes)", len);
        return false;
    }
    g_loadedSerial = serial;
    return true;
}

/* SceShell building a notification row's progress bar: remember where, act on the next tick. */
int32_t templateOpenHook(paf::Plugin *self, paf::ui::Widget *parent, const paf::IDParam &id,
                         const paf::Plugin::TemplateOpenParam &param) {
    /* TAI_CONTINUE casts to type(*)(), which C++ reads as taking no arguments */
    typedef int32_t (*Fn)(paf::Plugin *, paf::ui::Widget *, const paf::IDParam &, const paf::Plugin::TemplateOpenParam &);
    struct _tai_hook_user *cur = (struct _tai_hook_user *)g_tplRef, *next = (struct _tai_hook_user *)cur->next;
    int32_t ret = ((Fn)(next ? next->func : cur->old))(self, parent, id, param);
    uint32_t hash = *(const uint32_t *)((const char *)&id + 12);
    g_hookCalls++;
    /* the ids are hashed names (0x7678DE85...), not the rco's h000028D8: take any template
     * indicator_plugin opens; the tick drops it unless it sits in a ListItem with our title */
    (void)kTplProgressBar;
    if (!g_indicator) g_indicator = paf::Plugin::Find("indicator_plugin");
    if (g_active && g_nSeen < 32 && parent && userPtr(parent)) {
        Seen &e = g_seen[g_nSeen];
        e.hash = hash;
        e.ours = self == g_indicator;
        e.depth = 0;
        e.parentType = parent->GetTypeName();
        e.rowType = NULL;
        g_nSeen = g_nSeen + 1;
    }
    /* the row is the child this call just added: the parent's last one */
    if (hash == kTplNotifyRow && parent && userPtr(parent) && g_active) {
        int n = parent->GetChildrenNum();
        paf::ui::Widget *row = n > 0 ? parent->GetChild(n - 1) : NULL;
        if (row && userPtr(row)) {
            g_pending = row;
            g_pendingTicks = kPendingTicks;
        }
    }
    return ret;
}

void uiTick(void *) {
    for (; g_seenLogged < g_nSeen; g_seenLogged++) {
        const Seen &e = g_seen[g_seenLogged];
        logLine("tpl 0x%08X indicator=%d parent=%s", (unsigned)e.hash, e.ours, e.parentType ? e.parentType : "?");
    }
    if (g_active && !g_activeLogged) {
        g_activeLogged = 1;
        logLine("job on: hook calls since boot %d, indicator=%p", g_hookCalls, g_indicator);
    }
    paf::ui::Widget *pending = g_pending;
    if (!pending) return; /* the common case: nothing to do, no cost */
    if (!g_indicator) g_indicator = paf::Plugin::Find("indicator_plugin");
    if (!g_indicator) { g_pending = NULL; return; }
    char title[sizeof(g_title)];
    if (sceKernelTryLockMutex(g_lock, 1) < 0) return; /* worker holds it: next tick */
    sceClibMemcpy(title, g_title, sizeof(title));
    int haveIcon = g_pngLen > 0;
    sceKernelUnlockMutex(g_lock, 1);
    if (!title[0] || !haveIcon) { g_pending = NULL; return; }

    paf::ui::Widget *row = pending;
    int left = kMaxRowNodes;
    if (!rowHas(row, title, left)) {
        if (--g_pendingTicks <= 0) {
            g_pending = NULL; /* not ours, or texts never came */
            if (g_mismatchLogged++ < 5) logLine("row without '%s' (texts never matched)", title);
        }
        return;
    }
    g_pending = NULL;
    if (!g_dumped) { /* once: the row's layout, to pin the icon's id */
        g_dumped = 1;
        int budget = 60;
        dumpTree(row, 0, budget);
    }
    paf::ui::Widget *icon = row->FindChild(kRowIconButton);
    if (!icon) icon = iconOf(row, 0);
    if (!icon) {
        logLine("row for '%s' has no icon widget", title);
        return;
    }
    if (!loadSurface(g_indicator)) return;
    TexRef give(g_surface); /* the widget adds its own reference */
    int rc = icon->SetTexture(give.ptr);
    logLine("icon of '%s' set: 0x%08X (template hook calls so far %d)", title, (unsigned)rc, g_hookCalls);
}

}  // namespace

/* Called from vitaforge_bg.suprx's worker thread when the job's title or icon changes; png ""
 * stops the swap. Reads the PNG here, off SceShell's UI thread. */
extern "C" void vfi_set(const char *title, const char *png) {
    if (g_lock < 0) return;
    static uint8_t buf[kMaxPng];
    int len = 0;
    if (png && png[0]) {
        SceUID fd = sceIoOpen(png, SCE_O_RDONLY, 0);
        if (fd >= 0) {
            len = sceIoRead(fd, buf, sizeof(buf));
            sceIoClose(fd);
        }
        static const uint8_t kSig[8] = {0x89, 'P', 'N', 'G', '\r', '\n', 0x1A, '\n'};
        if (len < 8 || len >= (int)sizeof(buf) || sceClibMemcmp(buf, kSig, 8)) len = 0;
    }
    sceKernelLockMutex(g_lock, 1, NULL);
    sceClibStrncpy(g_title, title ? title : "", sizeof(g_title) - 1);
    sceClibStrncpy(g_png, png ? png : "", sizeof(g_png) - 1);
    if (len > 0) sceClibMemcpy(g_pngBuf, buf, len);
    g_pngLen = len;
    g_pngSerial++;
    g_active = len > 0;
    g_activeLogged = 0;
    sceKernelUnlockMutex(g_lock, 1);
    logLine("vfi_set title='%s' png='%s' bytes=%d", title ? title : "", png ? png : "", len);
}

extern "C" int module_start(SceSize, const void *) {
    g_lock = sceKernelCreateMutex("vfi_lock", 0, 0, NULL);
    if (g_lock < 0) return SCE_KERNEL_START_NO_RESIDENT;
    /* the export hook was refused with 0x90010006 (HOOK_ERROR) on hardware, 2026-12-07:
     * hook SceShell's own import of it instead (indicator_plugin lives in SceShell) */
    g_tplHook = taiHookFunctionImport(&g_tplRef, (const char *)TAI_MAIN_MODULE, kLibToplevel, kNidTemplateOpen, (const void *)templateOpenHook);
    logLine("TemplateOpen import hook: 0x%08X", (unsigned)g_tplHook);
    if (g_tplHook < 0) {
        g_tplHook = taiHookFunctionExport(&g_tplRef, "ScePaf", kLibToplevel, kNidTemplateOpen, (const void *)templateOpenHook);
        logLine("TemplateOpen export hook: 0x%08X", (unsigned)g_tplHook);
    }
    if (g_tplHook < 0) {
        return SCE_KERNEL_START_NO_RESIDENT;
    }
    paf::common::MainThreadCallList::Register(uiTick, NULL);
    logLine("vitaforge_icon v2 ready");
    return SCE_KERNEL_START_SUCCESS;
}

/* It stays: SceShell's UI thread keeps calling uiTick and the hook. */
extern "C" int module_stop(SceSize, const void *) { return SCE_KERNEL_STOP_CANCEL; }
