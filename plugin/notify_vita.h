#ifndef VF_NOTIFY_VITA_H
#define VF_NOTIFY_VITA_H

void notify_init(void);
void notify_stop(void);
void notify_mark_claimed(void);
void notify_send(const char *title, const char *msg);

#endif
