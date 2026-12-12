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
const int kMaxNodes = 400;     /* per tick, only within the ~1.5 s window */
const int kWindowFrames = 90; /* re-apply this long after the list is built (async icon loads) */
const int kMaxDepth = 24;
const uint32_t kTplNotifyRow = 0x7678DE85u; /* hardware log 2026-12-07: a notification row, opened into scroll_view_parent */

bool userPtr(const void *p) {
    uintptr_t a = (uintptr_t)p;
    return a >= 0x81000000u && a < 0xE0000000u && !(a & 3);
}

/* Plugin::draw_order, the plugin's open pages: a paf::vector (_data, _size, _capacity) at +0xA0
 * of { ui::Scene *page; int view_priority; int page_priority; } (ScePaf-RE plugin.h). The only
 * way in to widgets we trust: a page found there this frame is alive this frame. */
const int kPluginDrawOrder = 0xA0;
struct DrawOrder { paf::ui::Widget *page; int view_priority; int page_priority; };
struct DrawOrderVec { DrawOrder *data; uint32_t size; uint32_t cap; };

/* Written by the worker thread, read on the UI thread: a lock, never waited on from the UI side. */
SceUID g_lock = -1;
char g_title[128];   /* the notification's first line, for the log only */
uint8_t g_pngBuf[kMaxPng];
int g_pngLen;        /* bytes of the job's picture in g_pngBuf, 0 for none */
int g_pngSerial;     /* bumped when g_pngBuf changes */

/* UI thread only (the hook and the tick both run on SceShell's UI thread). Nothing here keeps a
 * widget between frames: v2 kept row pointers for ~30 frames, the panel closed, SceShell freed
 * the rows and crashed (C2-12828-1, 2026-12-07). Only a page pointer is kept, and it is used
 * only after it is found again among the plugin's open pages that same frame. */
paf::Plugin *g_indicator;
paf::ui::Widget *g_listPage; /* candidate page holding the list: re-validated before any use */
int g_window;                /* frames left to (re)apply after the list was built */
int g_loadedSerial = -1;
paf::graph::Surface *g_surface; /* the loaded picture, one reference held */
int g_logLines;
int g_hookCalls;
int g_outcomeLogs;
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

const char *typeOf(paf::ui::Widget *w) {
    const char *t = w->GetTypeName();
    return t ? t : "";
}

/* The live page `p` among indicator_plugin's open pages right now? */
bool pageIsOpen(paf::ui::Widget *p) {
    if (!g_indicator || !p) return false;
    const DrawOrderVec *vec = (const DrawOrderVec *)((const char *)g_indicator + kPluginDrawOrder);
    if (!userPtr(vec->data) || vec->size > 64) return false;
    for (uint32_t i = 0; i < vec->size; i++)
        if (vec->data[i].page == p) return true;
    return false;
}

/* From a live page: every notification row with a progress bar. A row is
 * list_item > button > composite_drawer { app_icon_simple, [composite_button], [progressbar] }
 * (hardware dump 2026-12-07); the title is drawn by composite_drawer, not a Text widget. */
struct Found { paf::ui::Widget *icon[4]; int rows, bars; };
void collect(paf::ui::Widget *w, int depth, int &left, Found &f) {
    if (!w || !userPtr(w) || depth > kMaxDepth || left-- <= 0) return;
    int n = w->GetChildrenNum();
    if (!sceClibStrncmp(typeOf(w), "composite_drawer", 17)) {
        paf::ui::Widget *icon = NULL;
        bool bar = false, cancel = false;
        for (int i = 0; i < n && i < 8; i++) {
            paf::ui::Widget *c = w->GetChild(i);
            if (!c || !userPtr(c)) continue;
            const char *t = typeOf(c);
            if (!sceClibStrncmp(t, "app_icon_simple", 16)) icon = c;
            else if (!sceClibStrncmp(t, "progressbar", 12)) bar = true;
            else if (!sceClibStrncmp(t, "composite_button", 17)) cancel = true;
        }
        /* finished rows keep a progressbar too (4 of them on hardware); only the running
         * notification has its cancel button (composite_button) */
        if (bar) f.bars++;
        if (icon && bar && cancel) {
            if (f.rows < 4) f.icon[f.rows] = icon;
            f.rows++;
        }
        return; /* a row's insides hold no further rows */
    }
    for (int i = 0; i < n && left > 0; i++) collect(w->GetChild(i), depth + 1, left, f);
}

paf::graph::Surface *currentTexture(paf::ui::Widget *w) {
    TexRef ref(NULL);
    w->GetTexture(ref.ptr);
    paf::graph::Surface *s = ref.ptr.get();
    if (s) s->UnsafeRelease();
    return s;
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

/* SceShell building a notification row: remember only which page it is on, act next ticks. */
int32_t templateOpenHook(paf::Plugin *self, paf::ui::Widget *parent, const paf::IDParam &id,
                         const paf::Plugin::TemplateOpenParam &param) {
    /* TAI_CONTINUE casts to type(*)(), which C++ reads as taking no arguments */
    typedef int32_t (*Fn)(paf::Plugin *, paf::ui::Widget *, const paf::IDParam &, const paf::Plugin::TemplateOpenParam &);
    struct _tai_hook_user *cur = (struct _tai_hook_user *)g_tplRef, *next = (struct _tai_hook_user *)cur->next;
    int32_t ret = ((Fn)(next ? next->func : cur->old))(self, parent, id, param);
    g_hookCalls++;
    uint32_t hash = *(const uint32_t *)((const char *)&id + 12);
    if (hash != kTplNotifyRow || !parent || !userPtr(parent)) return ret;
    if (!g_indicator) g_indicator = paf::Plugin::Find("indicator_plugin");
    if (g_outcomeLogs < 30) { g_outcomeLogs++; logLine("row template: picture=%d indicator=%d", g_pngLen, self == g_indicator); }
    if (!g_pngLen || self != g_indicator) return ret;
    /* parent is alive now: climb (bounded) to the first ancestor that is one of the plugin's
     * open pages; that page is the only pointer kept past this call */
    paf::ui::Widget *page = NULL;
    paf::ui::Widget *w = parent;
    for (int i = 0; i < kMaxDepth && !page && w && userPtr(w); i++, w = w->GetParent())
        if (pageIsOpen(w)) page = w;
    if (!page) {
        if (g_outcomeLogs < 30) { g_outcomeLogs++; logLine("row built outside indicator_plugin's open pages: left alone"); }
        return ret;
    }
    g_listPage = page;
    g_window = kWindowFrames;
    if (g_outcomeLogs < 30) { g_outcomeLogs++; logLine("list page %p (id 0x%08X): watching", page, page->GetName().GetIDHash()); }
    return ret;
}

void uiTick(void *) {
    if (!g_window) return; /* the common case: nothing to do, no cost */
    g_window--;
    if (!g_pngLen || !pageIsOpen(g_listPage)) { /* job over, or the panel closed: stop */
        if (g_outcomeLogs < 30) { g_outcomeLogs++; logLine("stop: picture=%d page open=%d", g_pngLen, pageIsOpen(g_listPage)); }
        g_window = 0;
        return;
    }
    Found f;
    f.rows = 0;
    f.bars = 0;
    int left = kMaxNodes;
    collect(g_listPage, 0, left, f);
    if (f.rows != 1) { /* none built yet, or another download too: never guess */
        if (!g_window && g_outcomeLogs < 30) { g_outcomeLogs++; logLine("panel: %d running rows, %d with a bar (%d nodes seen), icon left alone", f.rows, f.bars, kMaxNodes - left); }
        return;
    }
    paf::ui::Widget *icon = f.icon[0];
    if (!loadSurface(g_indicator)) {
        if (g_outcomeLogs < 30) { g_outcomeLogs++; logLine("picture would not load"); }
        g_window = 0;
        return;
    }
    if (currentTexture(icon) == g_surface) return; /* already ours; SceShell may reset it: retried */
    TexRef give(g_surface); /* the widget adds its own reference */
    int rc = icon->SetTexture(give.ptr);
    if (g_outcomeLogs < 30) { g_outcomeLogs++; logLine("icon set for '%s': 0x%08X", g_title, (unsigned)rc); }
}

}  // namespace

/* Called from vitaforge_bg.suprx's worker thread when the job's title or icon changes; png ""
 * stops the swap. Reads the PNG here, off SceShell's UI thread. A picture that can't be read
 * keeps the previous one: a game's data job has no picture of its own but shares the game's
 * notification (the bg plugin sends "" when the game changes). */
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
    int clear = !png || !png[0];
    sceKernelLockMutex(g_lock, 1, NULL);
    sceClibStrncpy(g_title, title ? title : "", sizeof(g_title) - 1);
    if (len > 0) {
        sceClibMemcpy(g_pngBuf, buf, len);
        g_pngLen = len;
        g_pngSerial++;
    } else if (clear) {
        g_pngLen = 0;
        g_pngSerial++;
    }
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
