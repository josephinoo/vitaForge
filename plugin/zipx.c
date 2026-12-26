/* Streaming ZIP extractor: ZIP64, stored + deflate, bounded memory.
 * No libc beyond zlib and plat.h, so it also builds into the shell plugin. */
#include "zipx.h"
#include "plat.h"
#include <string.h>
#include <zlib.h>

/* bigger ux0 requests are faster on stock firmware; two of these live during an extract */
#define CHUNK (64 * 1024) /* smaller slices: each one holds the card and CPU away from SceShell */
#define IO_RETRIES 4 /* waits 1, 2, 4 and 8 s */
static char name_buf[1024], path_buf[PLAT_PATH_MAX];

static uint32_t u16(const unsigned char *p) { return p[0] | p[1] << 8; }
static uint32_t u32(const unsigned char *p) { return p[0] | p[1] << 8 | (uint32_t)p[2] << 16 | (uint32_t)p[3] << 24; }
static uint64_t u64(const unsigned char *p) { return u32(p) | (uint64_t)u32(p + 4) << 32; }

int zipx_name_ok(const char *n, uint32_t len)
{
	if (len == 0 || len > 1000 || n[0] == '/') return 0;
	uint32_t comp = 0; /* length of the current path component */
	int dots = 1;      /* component is all dots so far */
	for (uint32_t i = 0; i <= len; i++) {
		char c = i < len ? n[i] : '/';
		if (c == 0 || c == '\\' || c == ':' || (unsigned char)c < 0x20) return 0;
		if (c == '/') {
			if (comp > 0 && dots && comp >= 2) return 0; /* ".." or "..." */
			comp = 0;
			dots = 1;
		} else {
			comp++;
			if (c != '.') dots = 0;
		}
	}
	return 1;
}

/* Two 64 KB read windows over the zip: one follows the central directory, the other the
 * entries' data. A zip of thousands of small files did ~4 seeks + small reads per file at far-apart
 * offsets; with the windows, ~200 index entries and whole small files come from one read each. */
enum { WIN = 65536, WIN_MAX_REQ = 16384 };
static struct { unsigned char *buf; int64_t off; uint32_t len; } W[2];
static int w_next;

static void drop_windows(void)
{
	plat_free(W[0].buf);
	plat_free(W[1].buf);
	memset(W, 0, sizeof(W));
}

static int raw_read_at(int fd, int64_t off, void *buf, uint32_t n);

/* "extract: disk error" was any of ~15 failures: worker.log now says which, with the SCE code
 * and the end of the path (plat_log keeps 40 characters of a tag). */
static int io_fail(const char *what, int64_t code, const char *path)
{
	plat_log(what, code);
	if (path) {
		size_t n = strlen(path);
		plat_log(path + (n > 40 ? n - 40 : 0), 0);
	}
	return ZIPX_E_IO;
}

/* read_at / raw_read_at: 0 ok, -1 the zip ends early, READ_IO the card or the open file failed */
#define READ_IO (-2)
static int read_fail(int r, int64_t off)
{
	return r == READ_IO ? io_fail("zipx: read failed", off, NULL) : ZIPX_E_FORMAT;
}

static int read_at(int fd, int64_t off, void *buf, uint32_t n)
{
	if (off < 0 || off > INT64_MAX - WIN) return -1; /* offsets come from the zip */
	if (!W[0].buf || !W[1].buf || n > WIN_MAX_REQ) return raw_read_at(fd, off, buf, n);
	for (int i = 0; i < 2; i++)
		if (W[i].len && off >= W[i].off && off + n <= W[i].off + W[i].len) {
			memcpy(buf, W[i].buf + (off - W[i].off), n);
			w_next = i ^ 1; /* keep this window, refill the other */
			return 0;
		}
	int i = w_next;
	W[i].len = 0;
	if (plat_seek(fd, off, 0) < 0) return READ_IO;
	uint32_t got = 0;
	while (got < WIN) {
		int r = plat_read(fd, W[i].buf + got, WIN - got);
		if (r < 0) return READ_IO;
		if (r == 0) break; /* end of the zip */
		got += (uint32_t)r;
	}
	if (got < n) return -1;
	W[i].off = off;
	W[i].len = got;
	w_next = i ^ 1;
	memcpy(buf, W[i].buf, n);
	return 0;
}

static int raw_read_at(int fd, int64_t off, void *buf, uint32_t n)
{
	if (plat_seek(fd, off, 0) < 0) return READ_IO;
	uint32_t got = 0;
	while (got < n) {
		int r = plat_read(fd, (char *)buf + got, n - got);
		if (r < 0) return READ_IO;
		if (r <= 0) return -1;
		got += (uint32_t)r;
	}
	return 0;
}

typedef struct { /* one central-directory entry */
	uint32_t method, crc, name_len;
	uint64_t csize, usize, lho;
	uint32_t next_off_delta; /* bytes to skip to the next entry */
} entry_t;

/* Reads the entry starting at cd_off; name goes to name_buf. */
static int read_entry(int fd, int64_t off, entry_t *e)
{
	unsigned char h[46];
	int r = read_at(fd, off, h, 46);
	if (r) return read_fail(r, off);
	if (u32(h) != 0x02014b50) return ZIPX_E_FORMAT;
	uint32_t flags = u16(h + 8), nlen = u16(h + 28), elen = u16(h + 30), clen = u16(h + 32);
	if (flags & 1) return ZIPX_E_FORMAT; /* encrypted */
	if (nlen >= sizeof(name_buf) || elen > 4096) return ZIPX_E_FORMAT;
	e->method = u16(h + 10);
	e->crc = u32(h + 16);
	e->csize = u32(h + 20);
	e->usize = u32(h + 24);
	e->lho = u32(h + 42);
	e->name_len = nlen;
	e->next_off_delta = 46 + nlen + elen + clen;
	if (read_at(fd, off + 46, name_buf, nlen)) return io_fail("zipx: read index failed", off, NULL);
	name_buf[nlen] = 0;
	for (uint32_t i = 0; i < nlen; i++) if (name_buf[i] == '\\') name_buf[i] = '/';
	if (e->csize == 0xFFFFFFFFu || e->usize == 0xFFFFFFFFu || e->lho == 0xFFFFFFFFu) {
		static unsigned char ex[4096];
		if (read_at(fd, off + 46 + nlen, ex, elen)) return io_fail("zipx: read index failed", off, NULL);
		for (uint32_t p = 0; p + 4 <= elen;) {
			uint32_t id = u16(ex + p), sz = u16(ex + p + 2), q = p + 4;
			if (q + sz > elen) return ZIPX_E_FORMAT;
			if (id == 1) { /* ZIP64 extended info: only the fields that were 0xFFFFFFFF */
				if (e->usize == 0xFFFFFFFFu) { if (q + 8 > p + 4 + sz) return ZIPX_E_FORMAT; e->usize = u64(ex + q); q += 8; }
				if (e->csize == 0xFFFFFFFFu) { if (q + 8 > p + 4 + sz) return ZIPX_E_FORMAT; e->csize = u64(ex + q); q += 8; }
				if (e->lho == 0xFFFFFFFFu) { if (q + 8 > p + 4 + sz) return ZIPX_E_FORMAT; e->lho = u64(ex + q); }
			}
			p += 4 + sz;
		}
	}
	return ZIPX_OK;
}

/* Finds the central directory: offset and entry count. */
static int find_cd(int fd, int64_t fsize, int64_t *cd_off, uint64_t *count)
{
	enum { TAIL_CAP = 65536 + 22 + 64, TAIL_MIN = 4096 };
	size_t cap = TAIL_CAP;
	unsigned char *tail = (unsigned char *)plat_alloc(cap);
	if (!tail) { cap = TAIL_MIN; tail = (unsigned char *)plat_alloc(cap); }
	if (!tail) return io_fail("zipx: out of memory", (int64_t)cap, NULL);
	int64_t span = fsize < (int64_t)cap ? fsize : (int64_t)cap;
	if (span < 22 || read_at(fd, fsize - span, tail, (uint32_t)span)) {
		plat_free(tail);
		return ZIPX_E_FORMAT;
	}
	int rc = ZIPX_E_FORMAT;
	for (int64_t i = span - 22; i >= 0; i--) {
		if (u32(tail + i) != 0x06054b50) continue;
		*count = u16(tail + i + 10);
		*cd_off = u32(tail + i + 16);
		if (*count == 0xFFFF || *cd_off == 0xFFFFFFFFu) { /* ZIP64 */
			unsigned char loc[20], z[56];
			int64_t eocd_abs = fsize - span + i;
			if (eocd_abs < 20 || read_at(fd, eocd_abs - 20, loc, 20) || u32(loc) != 0x07064b50) break;
			if (read_at(fd, (int64_t)u64(loc + 8), z, 56) || u32(z) != 0x06064b50) break;
			*count = u64(z + 32);
			*cd_off = (int64_t)u64(z + 48);
		}
		rc = ZIPX_OK;
		break;
	}
	plat_free(tail);
	return rc;
}

static int join(const char *dir, const char *name, const char *suffix)
{
	size_t d = strlen(dir), n = strlen(name), s = strlen(suffix);
	if (d + 1 + n + s >= sizeof(path_buf)) return -1;
	memcpy(path_buf, dir, d);
	size_t o = d;
	if (d && dir[d - 1] != '/') path_buf[o++] = '/';
	memcpy(path_buf + o, name, n);
	memcpy(path_buf + o + n, suffix, s + 1);
	return 0;
}

static void *zalloc_cb(void *o, unsigned items, unsigned size) { (void)o; return plat_alloc((size_t)items * size); }
static void zfree_cb(void *o, void *p) { (void)o; plat_free(p); }

uint32_t zipx_files;
uint64_t zipx_meta_us, zipx_inflate_us, zipx_io_us;
uint64_t zipx_meta_max_us, zipx_inflate_max_us, zipx_io_max_us; /* worst single call: a long SceIo op can't be yielded out of */
#define ACC(k, d) do { uint64_t d_ = (d); zipx_##k##_us += d_; if (d_ > zipx_##k##_max_us) zipx_##k##_max_us = d_; } while (0)
static struct { unsigned char *in, *out; uint32_t chunk; z_stream zs; int zready; } X;
static char made_dirs[8][256]; /* recent parents made, so their files skip mkdir_p (zips alternate folders) */
static unsigned made_next;

/* The Vita can't hold a file under 10 or more folders, and no game could open it there either: leave
 * it out instead of failing the whole zip (Mono's Compat.browser in Implosion's data, report 363). */
static int too_deep(const char *path, int code)
{
	int slashes = 0;
	for (const char *p = path; *p; p++) slashes += *p == '/';
	if (code != PLAT_EINVAL || slashes < 10) return 0;
	io_fail("zipx: skipped, too deep", code, path);
	return 1;
}

static int extract_one(int fd, const entry_t *e, const char *dir, int overwrite,
                       uint64_t *done, uint64_t total, zipx_progress cb, void *user)
{
	if (name_buf[e->name_len - 1] == '/') { /* directory entry */
		if (join(dir, name_buf, "")) return ZIPX_E_PATH;
		int r = plat_mkdir_p(path_buf);
		return r && !too_deep(path_buf, r) ? io_fail("zipx: mkdir failed", r, path_buf) : ZIPX_OK;
	}
	if (join(dir, name_buf, "")) return ZIPX_E_PATH;
	/* make the parent directory */
	size_t last = strlen(path_buf);
	while (last && path_buf[last - 1] != '/') last--;
	if (last > 1) {
		path_buf[last - 1] = 0;
		/* mkdir_p opens every level of the path: per file, that was thousands of ux0 directory
		 * reads for a data zip of small files (0.5 s slices that stalled SceShell, 2026-12-07) */
		int r = 0, hit = 0;
		for (unsigned k = 0; k < 8 && !hit; k++) hit = !strcmp(path_buf, made_dirs[k]);
		if (!hit) {
			r = plat_mkdir_p(path_buf);
			if (!r && strlen(path_buf) < sizeof(made_dirs[0])) strcpy(made_dirs[made_next++ & 7], path_buf);
		}
		path_buf[last - 1] = '/';
		if (r && too_deep(path_buf, r)) { *done += e->usize; return ZIPX_OK; }
		if (r) return io_fail("zipx: mkdir failed", r, path_buf);
	}
	char final_path[sizeof(path_buf)];
	strcpy(final_path, path_buf);
	if (join(dir, name_buf, ".vfpart")) return ZIPX_E_PATH;
	char part_path[sizeof(path_buf)];
	/* ZIPX_DIRECT: straight into the final name, as playstation-shell-companion does. A data zip put
	 * 3215 files in one folder, and on ux0 every create/rename/remove walks the whole folder:
	 * .vfpart + rename (+ remove on overwrite) cost ~850 ms a file (perf log 2026-12-08) */
	strcpy(part_path, overwrite == ZIPX_DIRECT ? final_path : path_buf);

	unsigned char lh[30];
	int lr = read_at(fd, (int64_t)e->lho, lh, 30);
	if (lr) return read_fail(lr, (int64_t)e->lho);
	if (u32(lh) != 0x04034b50) return ZIPX_E_FORMAT;
	int64_t data = (int64_t)e->lho + 30 + u16(lh + 26) + u16(lh + 28);
	int64_t pos = data;

	if (e->method != 0 && e->method != 8) return ZIPX_E_FORMAT;
	uint64_t m0 = plat_us();
	int out;
	if (!overwrite) {
		/* keep-existing: create-only open, one ux0 op for a new file instead of stat + open + rename
		 * Written in place, so an existing file only counts as done at its full
		 * size: a crash mid-write leaves it short, and the next run redoes it. */
		strcpy(part_path, final_path);
		out = plat_open(part_path, PLAT_WX);
		if (out == PLAT_EEXIST) {
			if (plat_file_size(part_path) == (int64_t)e->usize) { ACC(meta, plat_us() - m0); *done += e->usize; return ZIPX_OK; }
			out = plat_open(part_path, PLAT_W);
		}
	} else out = plat_open(part_path, PLAT_W);
	ACC(meta, plat_us() - m0);
	if (out < 0 && too_deep(part_path, out)) { *done += e->usize; return ZIPX_OK; }
	if (out < 0) return io_fail("zipx: create failed", out, part_path);
	unsigned char *in_buf = X.in, *out_buf = X.out;
	int rc = ZIPX_OK;
	uint32_t crc = (uint32_t)crc32(0L, Z_NULL, 0);
	uint64_t left = e->csize, wrote = 0;
	z_stream zs_dummy, *zsp = &zs_dummy;
	if (e->method == 8) {
		/* one inflater for the whole zip: a kernel memblock alloc/free per file (state, window,
		 * two 64 KB buffers) was most of a small file's cost inside SceShell (2026-12-08) */
		if (!X.zready) {
			memset(&X.zs, 0, sizeof(X.zs));
			X.zs.zalloc = zalloc_cb;
			X.zs.zfree = zfree_cb;
			if (inflateInit2(&X.zs, -15) != Z_OK) {
				if (W[0].buf || W[1].buf) {
					drop_windows();
					memset(&X.zs, 0, sizeof(X.zs));
					X.zs.zalloc = zalloc_cb;
					X.zs.zfree = zfree_cb;
				}
				if (inflateInit2(&X.zs, -15) != Z_OK) { plat_close(out); plat_remove(part_path); return io_fail("zipx: inflate init failed", 0, NULL); }
			}
			X.zready = 1;
		} else if (inflateReset(&X.zs) != Z_OK) { plat_close(out); plat_remove(part_path); return io_fail("zipx: inflate reset failed", 0, NULL); }
		zsp = &X.zs;
	} else memset(&zs_dummy, 0, sizeof(zs_dummy));
#define zs (*zsp)

	int stream_end = 0;
	while (rc == ZIPX_OK && !stream_end && (left > 0 || (e->method == 8 && zs.avail_in))) {
		uint32_t n = left > X.chunk ? X.chunk : (uint32_t)left;
		if (n) {
			uint64_t t0 = plat_us();
			/* small pieces come from the read window, big ones straight from the card */
			int bad = n > WIN_MAX_REQ ? raw_read_at(fd, pos, in_buf, n) : read_at(fd, pos, in_buf, n);
			ACC(io, plat_us() - t0);
			if (bad) { rc = read_fail(bad, pos); break; }
			pos += n;
			left -= n;
		}
		if (e->method == 0) {
			uint64_t t0 = plat_us();
			int w = plat_write(out, in_buf, n);
			uint64_t t1 = plat_us();
			ACC(io, t1 - t0);
			if (w != (int)n) { rc = io_fail("zipx: write failed", w, part_path); break; }
			crc = (uint32_t)crc32(crc, in_buf, n);
			ACC(inflate, plat_us() - t1);
			wrote += n;
			if (cb && cb(*done + wrote, total, user)) { rc = ZIPX_E_CANCEL; break; }
		} else {
			zs.next_in = in_buf;
			zs.avail_in = n;
			do {
				zs.next_out = out_buf;
				zs.avail_out = X.chunk;
				uint64_t t0 = plat_us();
				int z = inflate(&zs, Z_NO_FLUSH);
				ACC(inflate, plat_us() - t0);
				if (z != Z_OK && z != Z_STREAM_END && z != Z_BUF_ERROR) { rc = ZIPX_E_FORMAT; break; }
				uint32_t have = X.chunk - zs.avail_out;
				if (have) {
					if (wrote > e->usize || have > e->usize - wrote) { rc = ZIPX_E_CRC; break; }
					uint64_t t1 = plat_us();
					int w = plat_write(out, out_buf, have);
					uint64_t t2 = plat_us();
					ACC(io, t2 - t1);
					if (w != (int)have) { rc = io_fail("zipx: write failed", w, part_path); break; }
					crc = (uint32_t)crc32(crc, out_buf, have);
					ACC(inflate, plat_us() - t2); /* crc counts as CPU: libdeflate replaces both */
					wrote += have;
					/* per output chunk, not per input chunk: 64 KB of input can inflate to MBs,
					 * and the callback is where the worker yields and checks cancel */
					if (cb && cb(*done + wrote, total, user)) { rc = ZIPX_E_CANCEL; break; }
				}
				if (z == Z_STREAM_END) { stream_end = 1; break; }
				if (z == Z_BUF_ERROR && zs.avail_out) break;
			} while (zs.avail_in || !zs.avail_out);
		}
	}
#undef zs
	m0 = plat_us();
	plat_close(out);
	ACC(meta, plat_us() - m0);
	if (rc == ZIPX_OK && (wrote != e->usize || crc != e->crc)) rc = ZIPX_E_CRC;
	if (rc != ZIPX_OK) { plat_remove(part_path); return rc; }
	m0 = plat_us();
	zipx_files++;
	if (overwrite == ZIPX_DIRECT || !overwrite) { *done += wrote; return ZIPX_OK; }
	/* rename first: most data files are new, and a remove per file was one more ux0 op */
	if (plat_rename(part_path, final_path)) {
		if (overwrite) plat_remove(final_path);
		if (!overwrite || plat_rename(part_path, final_path)) { plat_remove(part_path); return io_fail("zipx: rename failed", 0, final_path); }
	}
	ACC(meta, plat_us() - m0);
	*done += wrote;
	return ZIPX_OK;
}

int zipx_extract(const char *zip_path, const char *dest_dir, int overwrite, zipx_progress cb, void *user)
{
	int64_t fsize = plat_file_size(zip_path);
	if (fsize < 0) return io_fail("zipx: zip missing", fsize, zip_path);
	if (fsize < 22) return ZIPX_E_FORMAT;
	int fd = plat_open(zip_path, PLAT_R);
	if (fd < 0) return io_fail("zipx: open zip failed", fd, zip_path);
	int64_t cd;
	uint64_t count;
	int rc = find_cd(fd, fsize, &cd, &count);
	memset(W, 0, sizeof(W));
	W[0].buf = (unsigned char *)plat_alloc(WIN);
	W[1].buf = (unsigned char *)plat_alloc(WIN); /* without them read_at reads straight */
	uint64_t total = 0;
	/* space: only what the card has to grow by, plus the biggest old file that
	 * coexists with its .vfpart while being replaced */
	uint64_t grow = 0, headroom = 0;
	entry_t e;
	/* pass 1: validate every name and total the size before writing anything */
	for (uint64_t i = 0, off = (uint64_t)cd; rc == ZIPX_OK && i < count; i++) {
		rc = read_entry(fd, (int64_t)off, &e);
		if (rc) break;
		if (!zipx_name_ok(name_buf, e.name_len)) { rc = ZIPX_E_PATH; break; }
		if (e.usize > UINT64_MAX - total) { rc = ZIPX_E_FORMAT; break; }
		total += e.usize;
		if (join(dest_dir, name_buf, "")) { rc = ZIPX_E_PATH; break; }
		off += e.next_off_delta;
		if ((i & 255) == 255 && cb && cb(0, 0, user)) rc = ZIPX_E_CANCEL;
	}
	int64_t free_b = -1;
	if (rc == ZIPX_OK) {
		int r = plat_mkdir_p(dest_dir);
		if (r) rc = io_fail("zipx: mkdir failed", r, dest_dir);
		else free_b = plat_free_space(dest_dir);
		if (free_b < 0) plat_log("zipx free space unknown", free_b);
	}
	/* the exact need stats every entry's old file: ~130 ms+ each on ux0, minutes for a data zip
	 * of thousands (perf log 2026-12-08: 5 min, 0 bytes written). Only when the whole size won't fit. */
	if (rc == ZIPX_OK && free_b >= 0 && (uint64_t)free_b < total + total / 50 + 1048576) {
		for (uint64_t i = 0, off = (uint64_t)cd; rc == ZIPX_OK && i < count; i++) {
			rc = read_entry(fd, (int64_t)off, &e);
			if (rc) break;
			off += e.next_off_delta;
			if (join(dest_dir, name_buf, "")) { rc = ZIPX_E_PATH; break; }
			int64_t old = plat_file_size(path_buf);
			if (old < 0) grow += e.usize;
			else if (overwrite) {
				uint64_t o = (uint64_t)old, both = o < e.usize ? o : e.usize;
				if (e.usize > o) grow += e.usize - o;
				if (both > headroom) headroom = both;
			}
			/* a stat per entry: a big index must yield often too (nothing written yet) */
			if ((i & 7) == 7 && cb && cb(0, 0, user)) rc = ZIPX_E_CANCEL;
		}
		uint64_t need = grow + headroom;
		if (rc == ZIPX_OK && (uint64_t)free_b < need + need / 50 + 1048576) rc = ZIPX_E_SPACE;
	}
	/* pass 2: extract */
	memset(made_dirs, 0, sizeof(made_dirs));
	made_next = 0;
	memset(&X, 0, sizeof(X));
	if (rc == ZIPX_OK) {
		/* Drop the optional read cache first, then step the chunk size down before giving up (report 480). */
		static const uint32_t sizes[] = { CHUNK, CHUNK, 16384, 4096 };
		for (int k = 0; k < 4; k++) {
			if (k == 1) drop_windows();
			X.chunk = sizes[k];
			X.in = (unsigned char *)plat_alloc(X.chunk);
			X.out = (unsigned char *)plat_alloc(X.chunk);
			if (X.in && X.out) break;
			plat_free(X.in); plat_free(X.out);
			X.in = X.out = NULL;
		}
		if (!X.in || !X.out) rc = io_fail("zipx: out of memory", X.chunk, NULL);
	}
	uint64_t done = 0;
	for (uint64_t i = 0, off = (uint64_t)cd; rc == ZIPX_OK && i < count; i++) {
		uint64_t before = done;
		rc = read_entry(fd, (int64_t)off, &e);
		if (rc == ZIPX_OK) rc = extract_one(fd, &e, dest_dir, overwrite, &done, total, cb, user);
		/* standby makes every open file invalid (what TheFloW's FdFix works around), and a busy card
		 * fails now and then: reopen the zip and redo this entry instead of losing the whole job */
		for (int t = 0; rc == ZIPX_E_IO && t < IO_RETRIES; t++) {
			int64_t left_b = plat_free_space(dest_dir);
			if (left_b >= 0 && left_b < (int64_t)X.chunk) { rc = ZIPX_E_SPACE; break; }
			plat_log("zipx: io retry", t + 1);
			plat_sleep_ms(1000u << t);
			done = before;
			if (cb && cb(done, total, user)) { rc = ZIPX_E_CANCEL; break; }
			if (fd >= 0) plat_close(fd);
			W[0].len = W[1].len = 0;
			fd = plat_open(zip_path, PLAT_R);
			if (fd < 0) { io_fail("zipx: reopen zip failed", fd, zip_path); continue; }
			rc = read_entry(fd, (int64_t)off, &e);
			if (rc == ZIPX_OK) rc = extract_one(fd, &e, dest_dir, overwrite, &done, total, cb, user);
		}
		if (rc == ZIPX_OK) off += e.next_off_delta;
		/* once per entry too: directories, empty and skipped files write nothing, and a zip
		 * of thousands of them must still yield and stay cancellable */
		if (rc == ZIPX_OK && cb && cb(done, total, user)) rc = ZIPX_E_CANCEL;
	}
	if (X.zready) inflateEnd(&X.zs);
	plat_free(X.in);
	plat_free(X.out);
	memset(&X, 0, sizeof(X));
	drop_windows();
	if (fd >= 0) plat_close(fd);
	return rc;
}

int zipx_top_names(const char *zip_path, void (*cb)(const char *name, void *u), void *u)
{
	static char seen[64][64];
	int nseen = 0;
	int64_t fsize = plat_file_size(zip_path);
	if (fsize < 22) return ZIPX_E_FORMAT;
	int fd = plat_open(zip_path, PLAT_R);
	if (fd < 0) return ZIPX_E_IO;
	int64_t cd;
	uint64_t count;
	entry_t e;
	int rc = find_cd(fd, fsize, &cd, &count);
	/* the read windows again: without them each entry was 2 seek+read of a few bytes, thousands
	 * of tiny card requests in a row right after a data zip finished */
	memset(W, 0, sizeof(W));
	W[0].buf = (unsigned char *)plat_alloc(WIN);
	W[1].buf = (unsigned char *)plat_alloc(WIN);
	for (uint64_t i = 0, off = (uint64_t)cd; rc == ZIPX_OK && i < count; i++) {
		rc = read_entry(fd, (int64_t)off, &e);
		if (rc) break;
		off += e.next_off_delta;
		if (!zipx_name_ok(name_buf, e.name_len)) continue;
		uint32_t n = 0;
		while (n < e.name_len && name_buf[n] != '/' && n < 63) n++;
		if (!n) continue;
		char top[64];
		memcpy(top, name_buf, n);
		top[n] = 0;
		int dup = 0;
		for (int k = 0; k < nseen && !dup; k++) dup = !strcmp(seen[k], top);
		if (dup || nseen >= 64) continue;
		memcpy(seen[nseen++], top, n + 1);
		cb(top, u);
	}
	plat_free(W[0].buf);
	plat_free(W[1].buf);
	memset(W, 0, sizeof(W));
	plat_close(fd);
	return rc;
}
