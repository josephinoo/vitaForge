/* Adaptive rest between extraction slices (MS Manners / TCP Nice style): our own open/close
 * latency rising above its baseline means SceShell is using the card, so rest longer; idle
 * user, rest less. Pure: no Vita calls, host-tested in test/unit.c. */
#ifndef PACE_H
#define PACE_H
#include <stdint.h>

typedef struct {
	uint32_t base_us; /* typical per-file open/close; 0 = not measured yet */
	uint32_t k_q8;    /* rest multiplier in 1/256: 256 = rest as long as the slice worked */
} pace_t;

void     pace_init(pace_t *p);
/* worked_ms: slice length; files/meta_us: files created and open/close time in it;
 * idle: no user input for a while. Returns the ms to sleep, within [floor_ms, 1000]. */
uint32_t pace_rest_ms(pace_t *p, uint32_t worked_ms, uint32_t files, uint64_t meta_us, int idle, uint32_t floor_ms);

#endif
