#ifndef VF_NOTIFY_VITA_H
#define VF_NOTIFY_VITA_H

void notify_init(void);
void notify_stop(void);
void notify_mark_claimed(void);
/* icon: this job's own png, or NULL for the shared staged icon */
void notify_send(const char *title, const char *msg, const char *icon);
/* SceShell's progress notification (the one system downloads show): title, and a line
 * with real bytes and percent. Call from the worker thread, never SceShell's UI thread. */
/* title_id: the job's game; its bubble is the icon once installed, else VitaForge's */
void notify_progress(const char *title, const char *sub, float percent, const char *title_id, const char *question);
void notify_progress_end(const char *title, const char *sub);
/* 1 while a progress notification is showing: its Finish line replaces the result toast */
int notify_progress_live(void);
/* 1 once after the user pressed the progress notification's cancel button */
int notify_cancel_take(void);
/* Job <id> finished: rewrites its native-bar card (ux0:bgdl/t/<folder>/d*.pdb) so it opens
 * the game (title_id installed) or nothing (data), never Photos. */
void notify_completed(const char *qdir, const char *id, const char *title_id);

#endif
