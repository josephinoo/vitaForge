#include "notify_vita.h"

void notify_init(void) {}
void notify_stop(void) {}
void notify_mark_claimed(void) {}
void notify_send(const char *title, const char *msg, const char *icon) { (void)title; (void)msg; (void)icon; }
void notify_completed(const char *qdir, const char *id, const char *title_id) { (void)qdir; (void)id; (void)title_id; }
void notify_progress(const char *title, const char *sub, float percent, const char *title_id, const char *icon) { (void)title; (void)sub; (void)percent; (void)title_id; (void)icon; }
void notify_progress_end(const char *title, const char *sub) { (void)title; (void)sub; }
int notify_progress_live(void) { return 0; }
