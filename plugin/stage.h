#ifndef STAGE_H
#define STAGE_H
/* Staged publication of extracted data: a job extracts into a private folder next to its
 * destination, then stage_merge moves it in. Portable (plat.h only), host-tested. */

/* Removes a file or a whole folder. 0 ok (also when it doesn't exist), <0 error. */
int stage_rmtree(const char *path);

/* Moves everything in folder `src` into folder `dst` (created if missing), then removes `src`.
 * An entry missing in dst goes in with one rename (a whole folder at once); a folder present in
 * both is merged; a file present in both is replaced. Files only in dst are kept (saves, configs).
 * `bak` (may be NULL): a replaced file is moved there under the same relative path instead of
 * deleted (undo log), so stage_merge(bak, dst, NULL) puts the old version back. An entry
 * already in bak is kept: after a crash, bak holds the original, never our own new file.
 * Idempotent: running it again after an interruption finishes the move (redo). 0 ok, <0 error. */
int stage_merge(const char *src, const char *dst, const char *bak);

#endif
