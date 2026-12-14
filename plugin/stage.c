#include "stage.h"
#include "plat.h"
#include <string.h>

/* Names are taken in batches and moved before listing again: entries leave src as they are
 * moved, so a fresh listing never sees one twice. Buffers live on the heap: the plugin thread
 * has a 32 KB stack and folders nest. */
#define BATCH 32
#define NAME_MAX_ 256

typedef struct {
	char names[BATCH][NAME_MAX_];
	int n, overflow;
	char a[PLAT_PATH_MAX], b[PLAT_PATH_MAX], c[PLAT_PATH_MAX];
} level_t;

static void collect(const char *name, void *u)
{
	level_t *L = u;
	size_t n = strlen(name);
	if (n >= NAME_MAX_) { L->overflow = 1; return; }
	if (L->n < BATCH) memcpy(L->names[L->n++], name, n + 1);
}

static int join(char *out, const char *dir, const char *name)
{
	size_t a = strlen(dir), b = strlen(name);
	if (a + b + 2 > PLAT_PATH_MAX) return -1;
	memcpy(out, dir, a);
	out[a] = '/';
	memcpy(out + a + 1, name, b + 1);
	return 0;
}

int stage_rmtree(const char *path)
{
	if (!plat_exists(path)) return 0;
	if (!plat_is_dir(path)) return plat_remove(path) ? -1 : 0;
	level_t *L = plat_alloc(sizeof(level_t));
	if (!L) return -1;
	int rc = 0;
	for (;;) {
		L->n = L->overflow = 0;
		if (plat_list(path, collect, L) || L->overflow) { rc = -1; break; }
		if (!L->n) break;
		for (int i = 0; i < L->n && !rc; i++)
			rc = join(L->a, path, L->names[i]) ? -1 : stage_rmtree(L->a);
		if (rc) break;
	}
	plat_free(L);
	return rc ? rc : plat_rmdir(path) ? -1 : 0;
}

/* dst entry `d` is about to be replaced: keep it in the undo folder (or drop it without one) */
static int set_aside(const char *d, const char *bak_entry)
{
	if (!bak_entry || plat_exists(bak_entry)) return stage_rmtree(d);
	const char *slash = strrchr(bak_entry, '/');
	char parent[PLAT_PATH_MAX];
	if (slash) {
		size_t n = (size_t)(slash - bak_entry);
		memcpy(parent, bak_entry, n);
		parent[n] = 0;
		if (plat_mkdir_p(parent)) return -1;
	}
	return plat_rename(d, bak_entry) ? -1 : 0;
}

int stage_merge(const char *src, const char *dst, const char *bak)
{
	if (!plat_exists(dst)) return plat_rename(src, dst) ? -1 : 0; /* the common case: one rename */
	if (!plat_is_dir(dst) && set_aside(dst, bak)) return -1;
	if (!plat_exists(dst)) return plat_rename(src, dst) ? -1 : 0;
	level_t *L = plat_alloc(sizeof(level_t));
	if (!L) return -1;
	int rc = 0;
	for (;;) {
		L->n = L->overflow = 0;
		if (plat_list(src, collect, L) || L->overflow) { rc = -1; break; }
		if (!L->n) break;
		for (int i = 0; i < L->n && !rc; i++) {
			if (join(L->a, src, L->names[i]) || join(L->b, dst, L->names[i]) ||
			    (bak && join(L->c, bak, L->names[i]))) { rc = -1; break; }
			const char *c = bak ? L->c : NULL;
			if (plat_is_dir(L->a)) rc = stage_merge(L->a, L->b, c); /* removes L->a when done */
			else {
				if (plat_exists(L->b) && set_aside(L->b, c)) { rc = -1; break; }
				rc = plat_rename(L->a, L->b) ? -1 : 0;
			}
		}
		if (rc) break;
	}
	plat_free(L);
	return rc ? rc : plat_rmdir(src) ? -1 : 0;
}
