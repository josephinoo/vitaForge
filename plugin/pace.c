#include "pace.h"

enum { K1 = 256, K_IDLE_MIN = K1 / 16, K_MAX = 8 * K1, REST_MAX_MS = 1000 };

void pace_init(pace_t *p)
{
	p->base_us = 0;
	p->k_q8 = K1;
}

uint32_t pace_rest_ms(pace_t *p, uint32_t worked_ms, uint32_t files, uint64_t meta_us, int idle, uint32_t floor_ms)
{
	if (files) {
		uint64_t per64 = meta_us / files;
		uint32_t per = per64 > 0xFFFFFFFFu ? 0xFFFFFFFFu : (uint32_t)per64;
		if (!p->base_us || per < p->base_us) p->base_us = per ? per : 1;
		/* contention: someone else holds the card (back off hard) */
		if (per > 2u * p->base_us) p->k_q8 = p->k_q8 * 2 > K_MAX ? K_MAX : p->k_q8 * 2;
		else {
			p->k_q8 -= p->k_q8 / 4;
			/* a folder filling up gets slower on its own (exFAT walks it): follow it slowly */
			p->base_us += (per - p->base_us) / 32;
		}
	}
	/* idle: may go below today's 1x; in use: never below it */
	uint32_t lo = idle ? K_IDLE_MIN : K1, hi = idle ? K1 : K_MAX;
	if (p->k_q8 < lo) p->k_q8 = lo;
	if (p->k_q8 > hi) p->k_q8 = hi;
	uint64_t meta_ms2 = meta_us / 500u; /* 2x open/close, in ms */
	uint64_t basis = worked_ms > meta_ms2 ? worked_ms : meta_ms2;
	uint64_t rest = basis * p->k_q8 / K1;
	if (rest < floor_ms) rest = floor_ms;
	if (rest > REST_MAX_MS) rest = REST_MAX_MS;
	return (uint32_t)rest;
}
