#include "notify_vita.h"

void notify_init(void) {}
void notify_stop(void) {}
void notify_mark_claimed(void) {}
void notify_send(const char *title, const char *msg) { (void)title; (void)msg; }
