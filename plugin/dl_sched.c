/* Portable parallel Range download scheduler (see dl_sched.h). */
#include "dl_sched.h"
#include <string.h>

void dl_sched_init(dl_sched_t *s, uint64_t start_off, uint64_t total_len, uint32_t chunk_sz)
{
	memset(s, 0, sizeof(*s));
	s->start_off = start_off;
	s->total_len = total_len;
	s->chunk_sz = chunk_sz ? chunk_sz : DL_CHUNK_SZ;
	if (total_len > start_off) {
		uint64_t rem = total_len - start_off;
		s->total_chunks = (rem + s->chunk_sz - 1) / s->chunk_sz;
	}
	for (int i = 0; i < DL_WIN_SLOTS; i++) {
		s->slots[i].owner = -1;
		s->slots[i].hedger = -1;
		s->slots[i].ready_buf = -1;
	}
	s->hedge_buf_worker = -1;
	s->active_workers = 2; /* start at 2, probe up to 3 after first 10 s window */
}

static uint32_t chunk_len(const dl_sched_t *s, uint64_t idx)
{
	uint64_t off = s->start_off + idx * (uint64_t)s->chunk_sz;
	if (off >= s->total_len) return 0;
	uint64_t rem = s->total_len - off;
	return rem > s->chunk_sz ? s->chunk_sz : (uint32_t)rem;
}

int dl_sched_take(dl_sched_t *s, int worker_id, uint64_t now_us, int allow_hedge, dl_task_t *out)
{
	if (s->failed || s->next_write >= s->total_chunks) return -1;
	if (worker_id < 0 || worker_id >= DL_MAX_WORKERS) return 0;
	if (worker_id >= s->active_workers) return 0;

	/* 1. Re-assign any previously failed chunk within the active window first. */
	uint64_t win_end = s->next_write + DL_WIN_SLOTS;
	if (win_end > s->total_chunks) win_end = s->total_chunks;
	for (uint64_t idx = s->next_write; idx < s->next_assign && idx < win_end; idx++) {
		dl_slot_t *sl = &s->slots[idx % DL_WIN_SLOTS];
		if (sl->chunk_idx == idx && sl->state == DL_SLOT_FREE && sl->owner < 0 && sl->hedger < 0) {
			sl->state = DL_SLOT_INFLIGHT;
			sl->owner = worker_id;
			sl->started_us = now_us;
			out->chunk_idx = idx;
			out->off = sl->off;
			out->len = sl->len;
			out->buf_idx = (int)(idx % DL_WIN_SLOTS);
			out->is_hedge = 0;
			return 1;
		}
	}

	/* 2. Assign the next fresh chunk if its window slot is completely free. */
	if (s->next_assign < win_end) {
		uint64_t idx = s->next_assign;
		dl_slot_t *sl = &s->slots[idx % DL_WIN_SLOTS];
		if (sl->state == DL_SLOT_FREE && sl->owner < 0 && sl->hedger < 0) {
			sl->chunk_idx = idx;
			sl->off = s->start_off + idx * (uint64_t)s->chunk_sz;
			sl->len = chunk_len(s, idx);
			sl->state = DL_SLOT_INFLIGHT;
			sl->owner = worker_id;
			sl->hedger = -1;
			sl->ready_buf = -1;
			sl->started_us = now_us;
			sl->retries = 0;
			s->next_assign++;
			out->chunk_idx = idx;
			out->off = sl->off;
			out->len = sl->len;
			out->buf_idx = (int)(idx % DL_WIN_SLOTS);
			out->is_hedge = 0;
			return 1;
		}
	}

	/* 3. Work-conserving hedge (LÆDGE, NSDI '21): only when no forward chunk is available
	 * and next_write has been head-of-line blocking for >= DL_HEDGE_US. */
	if (allow_hedge && s->next_write < s->next_assign && s->hedge_buf_worker < 0) {
		dl_slot_t *head = &s->slots[s->next_write % DL_WIN_SLOTS];
		if (head->chunk_idx == s->next_write &&
		    head->state == DL_SLOT_INFLIGHT &&
		    head->owner >= 0 && head->owner != worker_id &&
		    head->hedger < 0 &&
		    now_us >= head->started_us &&
		    now_us - head->started_us >= DL_HEDGE_US) {
			head->hedger = worker_id;
			s->hedge_buf_worker = worker_id;
			s->hedges++;
			out->chunk_idx = head->chunk_idx;
			out->off = head->off;
			out->len = head->len;
			out->buf_idx = DL_WIN_SLOTS;
			out->is_hedge = 1;
			return 1;
		}
	}

	return 0;
}

void dl_sched_done(dl_sched_t *s, int worker_id, uint64_t chunk_idx, int is_hedge,
                   int *winner, int *abort_worker)
{
	*winner = 0;
	*abort_worker = -1;
	dl_slot_t *sl = &s->slots[chunk_idx % DL_WIN_SLOTS];

	if (is_hedge && s->hedge_buf_worker == worker_id) {
		/* Keep hedge_buf_worker claimed if we win until release_written; free it if we lost. */
		if (sl->chunk_idx != chunk_idx || sl->state != DL_SLOT_INFLIGHT) {
			s->hedge_buf_worker = -1;
			if (sl->chunk_idx == chunk_idx && sl->hedger == worker_id) sl->hedger = -1;
			return;
		}
	}

	if (sl->chunk_idx != chunk_idx) return;

	if (sl->state == DL_SLOT_INFLIGHT) {
		sl->state = DL_SLOT_READY;
		sl->ready_buf = is_hedge ? DL_WIN_SLOTS : (int)(chunk_idx % DL_WIN_SLOTS);
		*winner = 1;
		if (is_hedge) {
			sl->hedger = -1;
			if (sl->owner >= 0) *abort_worker = sl->owner;
		} else {
			sl->owner = -1;
			if (sl->hedger >= 0) *abort_worker = sl->hedger;
		}
	} else {
		/* Peer already won: just clear our claim so the slot/buffer can be recycled. */
		if (is_hedge && sl->hedger == worker_id) sl->hedger = -1;
		if (!is_hedge && sl->owner == worker_id) sl->owner = -1;
	}
}

void dl_sched_fail(dl_sched_t *s, int worker_id, uint64_t chunk_idx, int is_hedge)
{
	dl_slot_t *sl = &s->slots[chunk_idx % DL_WIN_SLOTS];
	if (is_hedge && s->hedge_buf_worker == worker_id) s->hedge_buf_worker = -1;
	if (sl->chunk_idx != chunk_idx) return;

	if (is_hedge) {
		if (sl->hedger == worker_id) sl->hedger = -1;
	} else {
		if (sl->owner == worker_id) sl->owner = -1;
	}

	if (sl->state != DL_SLOT_INFLIGHT) return;

	/* If the other peer (owner or hedger) is still running, let it finish. */
	if (sl->owner >= 0 || sl->hedger >= 0) return;

	sl->retries++;
	if (sl->retries >= DL_CHUNK_RETRIES) {
		s->failed = 1;
	} else {
		sl->state = DL_SLOT_FREE;
	}
}

int dl_sched_peek_ready(const dl_sched_t *s, int *buf_idx, uint64_t *off, uint32_t *len)
{
	if (s->next_write >= s->total_chunks) return 0;
	const dl_slot_t *sl = &s->slots[s->next_write % DL_WIN_SLOTS];
	if (sl->chunk_idx != s->next_write || sl->state != DL_SLOT_READY) return 0;
	*buf_idx = sl->ready_buf;
	*off = sl->off;
	*len = sl->len;
	return 1;
}

void dl_sched_release_written(dl_sched_t *s)
{
	if (s->next_write >= s->total_chunks) return;
	dl_slot_t *sl = &s->slots[s->next_write % DL_WIN_SLOTS];
	if (sl->chunk_idx != s->next_write || sl->state != DL_SLOT_READY) return;
	if (sl->ready_buf == DL_WIN_SLOTS) s->hedge_buf_worker = -1;
	sl->state = DL_SLOT_FREE;
	sl->ready_buf = -1;
	s->next_write++;
}

int dl_sched_finished(const dl_sched_t *s)
{
	return s->next_write >= s->total_chunks;
}

int dl_sched_adapt(dl_sched_t *s, uint64_t window_bytes, uint64_t window_ms)
{
	if (window_ms == 0 || window_bytes == 0) return s->active_workers;
	uint64_t rate = (window_bytes * 1000ULL) / window_ms;

	if (s->probing) {
		s->probing = 0;
		s->settled_wins = 0;
		/* Keep the extra worker only if throughput rose by > 15% (Falcon utility margin). */
		if (s->prev_rate > 0 && rate > s->prev_rate + (s->prev_rate * 15ULL) / 100ULL) {
			s->prev_rate = rate;
		} else if (s->active_workers > 1) {
			s->active_workers--;
		}
		return s->active_workers;
	}

	if (s->prev_rate == 0) {
		s->prev_rate = rate;
		if (s->active_workers < DL_MAX_WORKERS) {
			s->active_workers++;
			s->probing = 1;
		}
		return s->active_workers;
	}

	s->settled_wins++;
	/* Re-probe periodically (every 3 windows = 30 s) in case link conditions changed. */
	if (s->settled_wins >= 3) {
		s->settled_wins = 0;
		s->prev_rate = rate;
		if (s->active_workers < DL_MAX_WORKERS) {
			s->active_workers++;
			s->probing = 1;
		}
	}
	return s->active_workers;
}
