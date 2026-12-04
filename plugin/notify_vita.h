#ifndef VF_NOTIFY_VITA_H
#define VF_NOTIFY_VITA_H

void notify_init(void);
void notify_stop(void);
void notify_mark_claimed(void);
/* icon: this job's own png, or NULL for the shared staged icon */
void notify_send(const char *title, const char *msg, const char *icon);
/* Job <id> finished: rewrites its native-bar card (ux0:bgdl/t/<folder>/d*.pdb) so it opens
 * the game (title_id installed) or nothing (data), never Photos. */
void notify_completed(const char *qdir, const char *id, const char *title_id);

#endif
