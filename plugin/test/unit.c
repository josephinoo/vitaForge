#include "../dl_sched.h"
#include "../jobs.h"
#include "../md5.h"
#include "../pace.h"
#include "../plat.h"
#include "../zipx.h"
#include "../stage.h"
#include <stdio.h>
#include <string.h>

static int fails;
#define CHECK(c) do { if (!(c)) { printf("FAIL %s:%d %s\n", __FILE__, __LINE__, #c); fails++; } } while (0)

static void md5_of(const char *s, char out[33]) { md5_t c; md5_init(&c); md5_update(&c, s, strlen(s)); md5_hex(&c, out); }

/* pace.c: back off on card contention, ease off slowly, rest less only while idle */
static void pace_tests(void)
{
	pace_t p;
	pace_init(&p);
	CHECK(pace_rest_ms(&p, 10, 1, 1000, 0, 4) == 10);           /* baseline 1 ms/file, 1x */
	CHECK(p.base_us == 1000 && p.k_q8 == 256);
	pace_rest_ms(&p, 10, 1, 5000, 0, 4);                         /* 5x the baseline: contention */
	CHECK(p.k_q8 == 512);
	for (int i = 0; i < 10; i++) pace_rest_ms(&p, 10, 1, 5000, 0, 4);
	CHECK(p.k_q8 == 8 * 256);                                    /* capped at 8x */
	CHECK(pace_rest_ms(&p, 10, 1, 1000, 0, 4) == 60);            /* back to normal: -25% -> 6x of 10 ms */
	CHECK(p.k_q8 == 1536);
	for (int i = 0; i < 40; i++) pace_rest_ms(&p, 10, 1, 1000, 0, 4);
	CHECK(p.k_q8 == 256);                                        /* in use: never below 1x */
	for (int i = 0; i < 40; i++) pace_rest_ms(&p, 10, 1, 1000, 1, 4);
	CHECK(p.k_q8 == 64);                                         /* idle: down to 0.25x */
	CHECK(pace_rest_ms(&p, 100, 0, 0, 1, 4) == 25);
	CHECK(pace_rest_ms(&p, 1, 0, 0, 1, 4) == 4);                 /* floor */
	CHECK(pace_rest_ms(&p, 100, 0, 0, 0, 4) == 100);             /* user back: 1x at once */
	{ /* a folder filling up: the baseline follows slow growth instead of reading it as contention */
		pace_t q; pace_init(&q);
		uint64_t per = 1000;
		for (int i = 0; i < 200; i++) { pace_rest_ms(&q, 10, 1, per, 1, 4); per += per / 100; }
		CHECK(q.k_q8 == 64);
		CHECK(q.base_us > 1000);
	}
	{ /* files == 0 leaves the state alone; rest capped at 1 s */
		pace_t q; pace_init(&q); q.base_us = 500; q.k_q8 = 2048;
		CHECK(pace_rest_ms(&q, 5000, 0, 0, 0, 4) == 1000);
		CHECK(q.base_us == 500 && q.k_q8 == 2048);
	}
}

extern unsigned long plat_posix_reads;
static void le16(FILE *f, unsigned v) { fputc(v & 255, f); fputc(v >> 8 & 255, f); }
static void le32(FILE *f, unsigned long v) { le16(f, v & 0xFFFF); le16(f, v >> 16 & 0xFFFF); }
static void count_top(const char *name, void *u) { (void)name; (*(int *)u)++; }

/* zipx_top_names on a zip of 500 empty stored files in 3 folders: the 3 names, and a few
 * windowed reads instead of two tiny reads per entry (6,500 card requests for 3,215 files) */
static void top_names_test(const char *dir)
{
	enum { N = 500 };
	char p[600], name[32];
	unsigned long lho[N];
	snprintf(p, sizeof p, "%s/many.zip", dir);
	FILE *f = fopen(p, "wb");
	if (!f) { CHECK(0); return; }
	for (int i = 0; i < N; i++) {
		int nl = snprintf(name, sizeof name, "d%d/f%04d.bin", i % 3, i);
		lho[i] = (unsigned long)ftell(f);
		le32(f, 0x04034b50); le16(f, 20); le16(f, 0); le16(f, 0); le32(f, 0);
		le32(f, 0); le32(f, 0); le32(f, 0); le16(f, (unsigned)nl); le16(f, 0);
		fwrite(name, 1, (size_t)nl, f);
	}
	unsigned long cd = (unsigned long)ftell(f);
	for (int i = 0; i < N; i++) {
		int nl = snprintf(name, sizeof name, "d%d/f%04d.bin", i % 3, i);
		le32(f, 0x02014b50); le16(f, 20); le16(f, 20); le16(f, 0); le16(f, 0); le32(f, 0);
		le32(f, 0); le32(f, 0); le32(f, 0); le16(f, (unsigned)nl); le16(f, 0); le16(f, 0);
		le16(f, 0); le16(f, 0); le32(f, 0); le32(f, lho[i]);
		fwrite(name, 1, (size_t)nl, f);
	}
	unsigned long cd_len = (unsigned long)ftell(f) - cd;
	le32(f, 0x06054b50); le16(f, 0); le16(f, 0); le16(f, N); le16(f, N);
	le32(f, cd_len); le32(f, cd); le16(f, 0);
	fclose(f);
	int tops = 0;
	unsigned long before = plat_posix_reads;
	CHECK(zipx_top_names(p, count_top, &tops) == ZIPX_OK);
	CHECK(tops == 3);
	CHECK(plat_posix_reads - before < 20);
}

/* dl_sched.c: ordered window, Falcon online concurrency, LÆDGE work-conserving hedging */
static void dl_sched_tests(void)
{
	dl_sched_t s;
	dl_task_t t0, t1, t2, th;
	int win, ab, bidx;
	uint64_t off;
	uint32_t len;

	/* Resume from 1000 with 5 chunks (last chunk partial = 100 bytes) */
	dl_sched_init(&s, 1000, 1000 + 4 * 1024 + 100, 1024);
	CHECK(s.total_chunks == 5 && s.active_workers == 2);
	/* Worker 2 sleeps while active_workers == 2 */
	CHECK(dl_sched_take(&s, 2, 100, 1, &t2) == 0);
	CHECK(dl_sched_take(&s, 0, 100, 1, &t0) == 1 && t0.chunk_idx == 0 && t0.off == 1000 && t0.len == 1024 && !t0.is_hedge);
	CHECK(dl_sched_take(&s, 1, 200, 1, &t1) == 1 && t1.chunk_idx == 1 && t1.off == 2024 && t1.len == 1024 && !t1.is_hedge);

	/* Out-of-order completion: chunk 1 finishes before chunk 0 -> writer still blocked on 0 */
	dl_sched_done(&s, 1, 1, 0, &win, &ab);
	CHECK(win == 1 && ab == -1);
	CHECK(!dl_sched_peek_ready(&s, &bidx, &off, &len));

	/* Fast worker 1 pulls chunks 2 and 3 while worker 0 is stalled on chunk 0 */
	CHECK(dl_sched_take(&s, 1, 300, 1, &t1) == 1 && t1.chunk_idx == 2);
	dl_sched_done(&s, 1, 2, 0, &win, &ab);
	CHECK(dl_sched_take(&s, 1, 400, 1, &t1) == 1 && t1.chunk_idx == 3);
	dl_sched_done(&s, 1, 3, 0, &win, &ab);

	/* Window is now full (slots 1..3 ready, slot 0 inflight): no hedge before DL_HEDGE_US */
	CHECK(dl_sched_take(&s, 1, 100 + DL_HEDGE_US - 1, 1, &th) == 0);
	/* A pipelined take never hedges */
	CHECK(dl_sched_take(&s, 1, 100 + DL_HEDGE_US, 0, &th) == 0 && s.hedges == 0);
	/* After DL_HEDGE_US, idle worker 1 hedges head chunk 0 into dedicated hedge buffer */
	CHECK(dl_sched_take(&s, 1, 100 + DL_HEDGE_US, 1, &th) == 1 && th.chunk_idx == 0 && th.is_hedge && th.buf_idx == DL_WIN_SLOTS);
	CHECK(s.hedges == 1);
	/* Hedger wins -> tells caller to abort stalled worker 0 */
	dl_sched_done(&s, 1, 0, 1, &win, &ab);
	CHECK(win == 1 && ab == 0);
	/* Writer pops 0 (from hedge buf), then 1, 2, 3 in strict order */
	CHECK(dl_sched_peek_ready(&s, &bidx, &off, &len) && bidx == DL_WIN_SLOTS && off == 1000 && len == 1024);
	dl_sched_release_written(&s);
	/* Stalled worker 0 finishes aborting -> slot 0 becomes reusable for chunk 4 */
	dl_sched_fail(&s, 0, 0, 0);
	for (uint64_t want = 1; want <= 3; want++) {
		CHECK(dl_sched_peek_ready(&s, &bidx, &off, &len) && off == 1000 + want * 1024);
		dl_sched_release_written(&s);
	}
	/* Tail chunk 4 has exact remaining length (100 bytes); fail once -> re-queued and succeeds */
	CHECK(dl_sched_take(&s, 0, 900, 1, &t0) == 1 && t0.chunk_idx == 4 && t0.len == 100);
	dl_sched_fail(&s, 0, 4, 0);
	CHECK(!s.failed);
	CHECK(dl_sched_take(&s, 1, 950, 1, &t1) == 1 && t1.chunk_idx == 4 && t1.len == 100);
	dl_sched_done(&s, 1, 4, 0, &win, &ab);
	CHECK(dl_sched_peek_ready(&s, &bidx, &off, &len) && len == 100);
	dl_sched_release_written(&s);
	CHECK(dl_sched_finished(&s));

	/* Falcon online concurrency controller: 2 -> probe 3 -> keep if >15% gain, else back off */
	dl_sched_init(&s, 0, 10 * 1024 * 1024, 256 * 1024);
	CHECK(dl_sched_adapt(&s, 500 * 1024, 10000) == 3);        /* baseline 50 KB/s -> probe 3 */
	CHECK(dl_sched_adapt(&s, 520 * 1024, 10000) == 2);        /* +4% (<15%) -> back off to 2 */
	CHECK(dl_sched_adapt(&s, 500 * 1024, 10000) == 2);        /* settled win 1 */
	CHECK(dl_sched_adapt(&s, 500 * 1024, 10000) == 2);        /* settled win 2 */
	CHECK(dl_sched_adapt(&s, 500 * 1024, 10000) == 3);        /* settled win 3 -> re-probe 3 */
	CHECK(dl_sched_adapt(&s, 800 * 1024, 10000) == 3);        /* +60% (>15%) -> keep 3 */
}

static void put(const char *dir, const char *rel, const char *text)
{
	char p[1024];
	snprintf(p, sizeof p, "%s/%s", dir, rel);
	char *slash = strrchr(p, '/'); *slash = 0; plat_mkdir_p(p); *slash = '/';
	FILE *f = fopen(p, "w"); fputs(text, f); fclose(f);
}
static int has(const char *dir, const char *rel, const char *text)
{
	char p[1024], b[64] = { 0 };
	snprintf(p, sizeof p, "%s/%s", dir, rel);
	FILE *f = fopen(p, "r"); if (!f) return 0;
	fgets(b, sizeof b, f); fclose(f);
	return !strcmp(b, text);
}
static int there(const char *dir, const char *rel)
{
	char p[1024];
	snprintf(p, sizeof p, "%s/%s", dir, rel);
	return plat_exists(p);
}

/* stage.c: shadow-copy publish with an undo folder */
static void stage_tests(const char *root)
{
	char src[512], dst[512], bak[512];
	snprintf(src, sizeof src, "%s/st_src", root);
	snprintf(dst, sizeof dst, "%s/st_dst", root);
	snprintf(bak, sizeof bak, "%s/st_bak", root);
	stage_rmtree(src); stage_rmtree(dst); stage_rmtree(bak);

	/* new folder: goes in whole */
	put(src, "Game/a.bin", "new-a"); put(src, "Game/sub/b.bin", "new-b");
	plat_mkdir_p(dst);
	CHECK(stage_merge(src, dst, bak) == 0);
	CHECK(has(dst, "Game/a.bin", "new-a") && has(dst, "Game/sub/b.bin", "new-b"));
	CHECK(!plat_exists(src) && !plat_exists(bak));

	/* update: replaced file goes to undo, user's save is kept, new file added */
	put(dst, "Game/save.dat", "mine");
	put(src, "Game/a.bin", "v2-a"); put(src, "Game/sub/c.bin", "v2-c");
	CHECK(stage_merge(src, dst, bak) == 0);
	CHECK(has(dst, "Game/a.bin", "v2-a") && has(dst, "Game/sub/c.bin", "v2-c"));
	CHECK(has(dst, "Game/save.dat", "mine") && has(dst, "Game/sub/b.bin", "new-b"));
	CHECK(has(bak, "Game/a.bin", "new-a") && !there(bak, "Game/save.dat"));
	CHECK(!plat_exists(src));

	/* rollback: the undo folder puts the old version back */
	CHECK(stage_merge(bak, dst, NULL) == 0);
	CHECK(has(dst, "Game/a.bin", "new-a") && !plat_exists(bak));

	/* redo after a crash: half the files already moved, the undo keeps the true original */
	put(src, "Game/a.bin", "v3-a"); put(src, "Game/sub/b.bin", "v3-b");
	put(bak, "Game/sub/b.bin", "orig-b");                 /* moved aside before the crash */
	char p[1024]; snprintf(p, sizeof p, "%s/Game/sub/b.bin", dst); remove(p); /* and not yet replaced */
	CHECK(stage_merge(src, dst, bak) == 0);
	CHECK(has(dst, "Game/a.bin", "v3-a") && has(dst, "Game/sub/b.bin", "v3-b"));
	CHECK(has(bak, "Game/sub/b.bin", "orig-b") && has(bak, "Game/a.bin", "new-a"));

	/* a file where a folder now goes, and the reverse */
	put(src, "Game/sub", "now-a-file");
	CHECK(stage_merge(src, dst, NULL) == 0 && has(dst, "Game/sub", "now-a-file"));
	CHECK(stage_rmtree(dst) == 0 && !plat_exists(dst) && stage_rmtree(bak) == 0);
	CHECK(stage_rmtree(dst) == 0); /* missing is fine */
}

int main(int argc, char **argv)
{
	pace_tests();
	dl_sched_tests();
	char h[33];
	md5_of("", h);                CHECK(!strcmp(h, "d41d8cd98f00b204e9800998ecf8427e"));
	md5_of("abc", h);             CHECK(!strcmp(h, "900150983cd24fb0d6963f7d28e17f72"));
	md5_of("The quick brown fox jumps over the lazy dog", h);
	CHECK(!strcmp(h, "9e107d9d372bb6826bd81d3542a419d6"));
	{ /* split updates must match one-shot across the 64-byte boundary */
		char big[200]; memset(big, 'a', 199); big[199] = 0;
		md5_t c; md5_init(&c); md5_update(&c, big, 63); md5_update(&c, big + 63, 100); md5_update(&c, big + 163, 36); md5_hex(&c, h);
		char one[33]; md5_of(big, one); CHECK(!strcmp(h, one));
	}

	CHECK(zipx_name_ok("a/b.txt", 7));
	CHECK(zipx_name_ok("dir/", 4));
	CHECK(zipx_name_ok("..hidden", 8));            /* a dotfile, not a traversal */
	CHECK(!zipx_name_ok("../x", 4));
	CHECK(!zipx_name_ok("a/../x", 6));
	CHECK(!zipx_name_ok("a/..", 4));
	CHECK(!zipx_name_ok("/abs", 4));
	CHECK(!zipx_name_ok("a\\b", 3));
	CHECK(!zipx_name_ok("ux0:/x", 6));
	CHECK(!zipx_name_ok("", 0));

	{ /* time left in the notification */
		char e[24];
		jobs_fmt_eta(e, sizeof(e), 0);    CHECK(!strcmp(e, ""));
		jobs_fmt_eta(e, sizeof(e), 45);   CHECK(!strcmp(e, " \xc2\xb7 45 s"));
		jobs_fmt_eta(e, sizeof(e), 61);   CHECK(!strcmp(e, " \xc2\xb7 2 min"));
		jobs_fmt_eta(e, sizeof(e), 5999); CHECK(!strcmp(e, " \xc2\xb7 100 min"));
		jobs_fmt_eta(e, sizeof(e), 6000); CHECK(!strcmp(e, " \xc2\xb7 2 h"));
		jobs_fmt_eta(e, 4, 45);           CHECK(strlen(e) == 3); /* truncated, still terminated */
	}
	/* the notification's owner, so its icon */
	CHECK(!strcmp(jobs_pick_owner("PORT00001", 1), "PORT00001"));
	CHECK(!strcmp(jobs_pick_owner("PORT00001", 0), "VITAFORGE"));
	CHECK(!strcmp(jobs_pick_owner("", 1), "VITAFORGE"));
	CHECK(!strcmp(jobs_pick_owner(NULL, 1), "VITAFORGE"));
	CHECK(!strcmp(jobs_pick_owner("PORT0001", 1), "VITAFORGE"));
	CHECK(!strcmp(jobs_pick_owner("PORT000011", 1), "VITAFORGE"));

	if (argc > 1) { /* jobs roundtrip in the given scratch dir */
		char p[600]; job_t j, k; state_t s, t;
		memset(&j, 0, sizeof j);
		strcpy(j.url, "https://x/y.zip?a=b=c"); strcpy(j.dest, "ux0:data/game.zip"); strcpy(j.name, "Game");
		strcpy(j.kind, "data"); strcpy(j.md5, "d41d8cd98f00b204e9800998ecf8427e"); j.size = 5368709120ULL; j.overwrite = 1; j.created = 1795000000;
		snprintf(p, sizeof p, "%s/1.job", argv[1]);
		CHECK(job_write(p, &j) == 0);
		CHECK(job_read(p, &k) == 0);
		CHECK(!strcmp(k.url, j.url) && !strcmp(k.dest, j.dest) && k.size == j.size && k.overwrite == 1 && !strcmp(k.kind, "data"));
		strcpy(j.kind, "vpk_only"); /* ROM jobs: once cut to "vpk_onl" and refused */
		CHECK(job_write(p, &j) == 0 && job_read(p, &k) == 0 && !strcmp(k.kind, "vpk_only"));
		memset(&s, 0, sizeof s); s.status = JS_EXTRACTING; s.downloaded = 7; s.total = 9; s.extract_done = 3; strcpy(s.error, "boom");
		snprintf(p, sizeof p, "%s/1.state", argv[1]);
		CHECK(state_write(p, &s) == 0);
		CHECK(state_read(p, &t) == 0 && t.status == JS_EXTRACTING && t.downloaded == 7 && t.extract_done == 3 && !strcmp(t.error, "boom"));
		/* a data job extracting into the installed game's own folder (VPK installed in the app) */
		memset(&j, 0, sizeof j);
		strcpy(j.url, "https://x/d.zip"); strcpy(j.dest, "ux0:data/vitaforge/queue/port_data.zip");
		strcpy(j.extract_to, "ux0:app/PORT00001/assets"); strcpy(j.name, "Port (Data)");
		strcpy(j.kind, "data"); strcpy(j.title_id, "PORT00001"); j.size = 9; j.overwrite = 1;
		snprintf(p, sizeof p, "%s/2.job", argv[1]);
		CHECK(job_write(p, &j) == 0 && job_read(p, &k) == 0);
		CHECK(!strcmp(k.kind, "data") && !strcmp(k.extract_to, j.extract_to) && !strcmp(k.title_id, "PORT00001"));
		CHECK(!strcmp(k.dest, j.dest) && !strcmp(k.name, j.name) && k.size == 9 && k.overwrite == 1);
		snprintf(p, sizeof p, "%s/nope.job", argv[1]);
		CHECK(job_read(p, &k) < 0);
		CHECK(!plat_exists("/nonexistent/x"));
		top_names_test(argv[1]);
		stage_tests(argv[1]);
	}
	printf(fails ? "unit: %d FAILED\n" : "unit: all passed\n", fails);
	return fails != 0;
}
