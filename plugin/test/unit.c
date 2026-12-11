#include "../jobs.h"
#include "../md5.h"
#include "../pace.h"
#include "../plat.h"
#include "../zipx.h"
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

int main(int argc, char **argv)
{
	pace_tests();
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
	}
	printf(fails ? "unit: %d FAILED\n" : "unit: all passed\n", fails);
	return fails != 0;
}
