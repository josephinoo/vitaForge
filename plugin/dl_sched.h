/* Portable parallel Range download scheduler:
 * - Decoupled N-network / 1-disk sliding window (Swargo et al., SC '25)
 * - Online adaptive concurrency 1..3 (Falcon, Arifuzzaman et al., IEEE TPDS '23)
 * - Work-conserving straggler hedging (LÆDGE, Primorac et al., USENIX NSDI '21)
 * Zero OS/libc dependencies beyond <stdint.h> and <string.h>. */
#ifndef VITAFORGE_DL_SCHED_H
#define VITAFORGE_DL_SCHED_H

#include <stdint.h>

#define DL_MAX_WORKERS  3
#define DL_WIN_SLOTS    8 /* 4 let one slow chunk stall every worker (archive.org, 2026-12-15) */
#define DL_TOTAL_BUFS   (DL_WIN_SLOTS + 1) /* slots + 1 dedicated hedge buffer */
#define DL_CHUNK_SZ     (128u * 1024u)     /* 9 x 128 KiB = 1.1 MiB in SceShell */
#define DL_HEDGE_US     (2000000ULL)       /* 2 s head-of-line stall before hedging (a chunk takes ~0.3-0.9 s) */
#define DL_CHUNK_RETRIES 5

enum {
	DL_SLOT_FREE = 0,
	DL_SLOT_INFLIGHT = 1,
	DL_SLOT_READY = 2,
};

typedef struct {
	uint64_t chunk_idx;
	uint64_t off;
	uint32_t len;
	int state;
	int owner;      /* primary worker id, or -1 */
	int hedger;     /* hedging worker id, or -1 */
	int ready_buf;  /* buffer index [0..DL_TOTAL_BUFS-1] holding completed data */
	uint64_t started_us;
	int retries;
} dl_slot_t;

typedef struct {
	uint64_t start_off;
	uint64_t total_len;
	uint32_t chunk_sz;
	uint64_t total_chunks;
	uint64_t next_write;
	uint64_t next_assign;
	dl_slot_t slots[DL_WIN_SLOTS];
	int hedge_buf_worker; /* worker id currently using buf[DL_WIN_SLOTS], or -1 */
	int active_workers;   /* 1..DL_MAX_WORKERS (Falcon online controller) */
	int probing;          /* 1: evaluating active_workers against prev_rate */
	int settled_wins;     /* windows elapsed since last probe */
	uint64_t prev_rate;   /* bytes/s of baseline level */
	uint32_t hedges;      /* diagnostic counter */
	int failed;           /* 1: a chunk exhausted retries */
} dl_sched_t;

typedef struct {
	uint64_t chunk_idx;
	uint64_t off;
	uint32_t len;
	int buf_idx;
	int is_hedge;
} dl_task_t;

void dl_sched_init(dl_sched_t *s, uint64_t start_off, uint64_t total_len, uint32_t chunk_sz);

/* Assigns the next chunk or (allow_hedge) a work-conserving hedge of next_write. A pipelined
 * take passes allow_hedge = 0: a hedge queued behind another body would not cut the stall.
 * Returns 1 if a task was assigned, 0 if the worker should wait (or is above active_workers),
 * -1 if all chunks are written or the transfer failed. */
int dl_sched_take(dl_sched_t *s, int worker_id, uint64_t now_us, int allow_hedge, dl_task_t *out);

/* Marks a worker's task completed.
 * *winner is 1 if this worker's buffer became the authoritative slot data.
 * *abort_worker is the losing peer's worker_id (to abort its socket), or -1. */
void dl_sched_done(dl_sched_t *s, int worker_id, uint64_t chunk_idx, int is_hedge,
                   int *winner, int *abort_worker);

/* Marks a worker's task failed (re-queues if primary and not already completed). */
void dl_sched_fail(dl_sched_t *s, int worker_id, uint64_t chunk_idx, int is_hedge);

/* If next_write is READY, outputs its buffer index, byte offset, and length and returns 1.
 * The caller MUST call dl_sched_release_written() after writing the buffer to disk. */
int dl_sched_peek_ready(const dl_sched_t *s, int *buf_idx, uint64_t *off, uint32_t *len);

/* Releases the slot (and hedge buffer if used) after next_write was written to disk. */
void dl_sched_release_written(dl_sched_t *s);

/* True when all chunks have been written to disk. */
int dl_sched_finished(const dl_sched_t *s);

/* Falcon-style 10 s online concurrency update: returns the new active_workers (1..3). */
int dl_sched_adapt(dl_sched_t *s, uint64_t window_bytes, uint64_t window_ms);

#endif
